use crate::platform::{atomic_write, private_dir};
use prost::Message;
use ring::signature;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spki::{ObjectIdentifier, SubjectPublicKeyInfoRef};
use std::{
    collections::HashSet,
    fs::{File, Metadata, OpenOptions},
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zip::ZipArchive;

pub(crate) const MAX_CRX: u64 = 64 << 20;
const MAX_HEADER: usize = 1 << 20;
const MAX_MANIFEST: u64 = 1 << 20;
const MAX_CONTENTS: u64 = 256 << 20;
const MAX_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 32;
const RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const EC: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const P256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExtensionSource {
    Crx {
        path: PathBuf,
        // SDK cache callers must pass the digest from verified package metadata.
        sha256: Option<String>,
    },
    Unpacked {
        path: PathBuf,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionKind {
    Crx,
    Unpacked,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedExtension {
    pub kind: ExtensionKind,
    pub path: PathBuf,
    pub version: String,
    pub extension_id: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Message)]
struct CrxHeader {
    #[prost(message, repeated, tag = "2")]
    rsa: Vec<Proof>,
    #[prost(message, repeated, tag = "3")]
    ec: Vec<Proof>,
    #[prost(bytes, repeated, tag = "10000")]
    signed: Vec<Vec<u8>>,
}

#[derive(Message)]
struct Proof {
    #[prost(bytes, repeated, tag = "1")]
    public_key: Vec<Vec<u8>>,
    #[prost(bytes, repeated, tag = "2")]
    signature: Vec<Vec<u8>>,
}

#[derive(Message)]
struct SignedData {
    #[prost(bytes, repeated, tag = "1")]
    crx_id: Vec<Vec<u8>>,
}

#[derive(Deserialize)]
struct Manifest {
    manifest_version: u32,
    name: String,
    version: String,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid extension source")
}

fn manifest(mut file: impl Read) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_MANIFEST + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(invalid());
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if manifest.manifest_version != 3
        || manifest.name.trim().is_empty()
        || !valid_version(&manifest.version)
    {
        return Err(invalid());
    }
    Ok(manifest.version)
}

pub(crate) fn valid_version(version: &str) -> bool {
    version_components(version).is_some()
}

pub(crate) fn version_components(version: &str) -> Option<[u16; 4]> {
    let mut components = [0; 4];
    for (index, part) in version.split('.').enumerate() {
        if part.is_empty()
            || part.len() > 5
            || !part.bytes().all(|byte| byte.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *components.get_mut(index)? = part.parse().ok()?;
    }
    (components != [0; 4]).then_some(components)
}

fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(crate) fn open_file(path: &Path) -> io::Result<File> {
    if !path.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(invalid());
    }
    Ok(file)
}

fn portable_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

fn validate_entry_count(bytes: &[u8], offset: u64, count: usize) -> io::Result<()> {
    let mut tail = bytes.get(offset as usize..).ok_or_else(invalid)?;
    for _ in 0..count {
        let row = tail.get(..46).ok_or_else(invalid)?;
        if !row.starts_with(b"PK\x01\x02") {
            return Err(invalid());
        }
        let variable = row[28..34]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]) as usize)
            .sum::<usize>();
        tail = tail.get(46 + variable..).ok_or_else(invalid)?;
    }
    // ZipArchive indexes by name, so a duplicate central-directory record
    // would otherwise be hidden from the checks below.
    if !tail.starts_with(b"PK\x05\x06") && !tail.starts_with(b"PK\x06\x06") {
        return Err(invalid());
    }
    Ok(())
}

fn archive_version(bytes: &[u8]) -> io::Result<String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| invalid())?;
    if archive.len() > MAX_ENTRIES {
        return Err(invalid());
    }
    validate_entry_count(bytes, archive.central_directory_start(), archive.len())?;
    let mut names = HashSet::new();
    let mut remaining = MAX_CONTENTS;
    let mut version = None;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|_| invalid())?;
        let raw = std::str::from_utf8(entry.name_raw()).map_err(|_| invalid())?;
        let name = raw.strip_suffix('/').unwrap_or(raw);
        let directory = entry.is_dir();
        let size = entry.size();
        let file_type = if directory { 0o040000 } else { 0o100000 };
        if entry.is_symlink()
            || (directory && size != 0)
            || entry.unix_mode().is_some_and(|mode| {
                let mode = mode & 0o170000;
                mode != 0 && mode != file_type
            })
            || name.split('/').count() > MAX_DEPTH
            || !name.split('/').all(portable_component)
            || !names.insert(name.to_lowercase())
        {
            return Err(invalid());
        }
        remaining = remaining.checked_sub(size).ok_or_else(invalid)?;
        if name == "manifest.json" && !directory {
            version = Some(manifest(&mut entry)?);
        } else if !directory
            && io::copy(&mut entry.take(size + 1), &mut io::sink()).map_err(|_| invalid())? != size
        {
            return Err(invalid());
        }
    }
    version.ok_or_else(invalid)
}

fn verify_proof(proof: &Proof, rsa: bool, id: &[u8], signed_message: &[u8]) -> bool {
    let ([key], [proof_signature]) = (proof.public_key.as_slice(), proof.signature.as_slice())
    else {
        return false;
    };
    if key.len() > 8192 || proof_signature.len() > 1024 || &Sha256::digest(key)[..16] != id {
        return false;
    }
    let Ok(spki) = SubjectPublicKeyInfoRef::try_from(key.as_slice()) else {
        return false;
    };
    let Some(public_key) = spki.subject_public_key.as_bytes() else {
        return false;
    };
    let algorithm: &dyn signature::VerificationAlgorithm = match (rsa, spki.algorithm.oid) {
        (true, RSA) => &signature::RSA_PKCS1_2048_8192_SHA256,
        (false, EC) if spki.algorithm.parameters_oid() == Ok(P256) => {
            &signature::ECDSA_P256_SHA256_ASN1
        }
        _ => return false,
    };
    signature::UnparsedPublicKey::new(algorithm, public_key)
        .verify(signed_message, proof_signature)
        .is_ok()
}

pub(crate) fn verify_crx(bytes: &[u8]) -> io::Result<(String, String)> {
    if !bytes.starts_with(b"Cr24\x03\0\0\0") {
        return Err(invalid());
    }
    let length = bytes.get(8..12).ok_or_else(invalid)?;
    let header_size = u32::from_le_bytes(length.try_into().unwrap()) as usize;
    if header_size > MAX_HEADER {
        return Err(invalid());
    }
    let (header, archive) = bytes[12..]
        .split_at_checked(header_size)
        .ok_or_else(invalid)?;
    let header = CrxHeader::decode(header).map_err(|_| invalid())?;
    let [signed] = header.signed.as_slice() else {
        return Err(invalid());
    };
    let id = SignedData::decode(signed.as_slice()).map_err(|_| invalid())?;
    let [id] = id.crx_id.as_slice() else {
        return Err(invalid());
    };
    if id.len() != 16 || header.rsa.len() + header.ec.len() > 32 {
        return Err(invalid());
    }
    let mut message = Vec::with_capacity(20 + signed.len() + archive.len());
    message.extend_from_slice(b"CRX3 SignedData\0");
    message.extend_from_slice(&(signed.len() as u32).to_le_bytes());
    message.extend_from_slice(signed);
    message.extend_from_slice(archive);
    if !header
        .rsa
        .iter()
        .any(|proof| verify_proof(proof, true, id, &message))
        && !header
            .ec
            .iter()
            .any(|proof| verify_proof(proof, false, id, &message))
    {
        return Err(invalid());
    }
    let extension_id = id
        .iter()
        .flat_map(|byte| {
            [
                char::from(b'a' + (byte >> 4)),
                char::from(b'a' + (byte & 15)),
            ]
        })
        .collect();
    Ok((extension_id, archive_version(archive)?))
}

struct DirectoryBudget {
    entries: usize,
    bytes: u64,
}

fn copy_directory(
    source: &Path,
    destination: &Path,
    depth: usize,
    budget: &mut DirectoryBudget,
) -> io::Result<()> {
    let metadata = source.symlink_metadata()?;
    if depth >= MAX_DEPTH || !metadata.is_dir() || is_link(&metadata) {
        return Err(invalid());
    }
    private_dir(destination)?;
    let mut names = HashSet::new();
    for item in source.read_dir()? {
        let item = item?;
        let name = item.file_name();
        let name = name.to_str().ok_or_else(invalid)?;
        if !portable_component(name) || !names.insert(name.to_lowercase()) {
            return Err(invalid());
        }
        budget.entries = budget.entries.checked_sub(1).ok_or_else(invalid)?;
        let source = item.path();
        let destination = destination.join(name);
        if item.file_type()?.is_dir() {
            copy_directory(&source, &destination, depth + 1, budget)?;
        } else {
            let input = open_file(&source)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(destination)?;
            let transferred = io::copy(&mut input.take(budget.bytes + 1), &mut output)?;
            budget.bytes = budget.bytes.checked_sub(transferred).ok_or_else(invalid)?;
        }
    }
    Ok(())
}

// The SDK cache adapter can pass a local CRX and its expected digest with
// ExtensionSource::Crx. Chromium receives a per-profile copy for its native UI.
pub fn stage(
    root: &Path,
    profile_id: Uuid,
    source: &ExtensionSource,
) -> io::Result<StagedExtension> {
    let path = match source {
        ExtensionSource::Crx { path, .. } | ExtensionSource::Unpacked { path } => path,
    };
    if profile_id.is_nil() || !path.is_absolute() {
        return Err(invalid());
    }
    let root = root.canonicalize()?;
    let resolved = path.canonicalize()?;
    if resolved.starts_with(&root)
        || (matches!(source, ExtensionSource::Unpacked { .. }) && root.starts_with(&resolved))
    {
        return Err(invalid());
    }
    let profile = root.join(profile_id.to_string());
    private_dir(&profile)?;
    let sources = profile.join("vanta-extension-sources");
    private_dir(&sources)?;
    match source {
        ExtensionSource::Crx { path, sha256 } => {
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("crx"))
            {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            open_file(path)?.take(MAX_CRX + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_CRX {
                return Err(invalid());
            }
            let digest = hex::encode(Sha256::digest(&bytes));
            if sha256
                .as_ref()
                .is_some_and(|expected| !expected.eq_ignore_ascii_case(&digest))
            {
                return Err(invalid());
            }
            let (extension_id, version) = verify_crx(&bytes)?;
            let path = sources.join(format!("{digest}.crx"));
            atomic_write(&path, &bytes)?;
            Ok(StagedExtension {
                kind: ExtensionKind::Crx,
                path,
                version,
                extension_id: Some(extension_id),
                sha256: Some(digest),
            })
        }
        ExtensionSource::Unpacked { path } => {
            let temporary = tempfile::Builder::new()
                .prefix("source-")
                .tempdir_in(sources)?;
            let destination = temporary.path().join("unpacked");
            let mut budget = DirectoryBudget {
                entries: MAX_ENTRIES,
                bytes: MAX_CONTENTS,
            };
            copy_directory(path, &destination, 0, &mut budget)?;
            let version = manifest(open_file(&destination.join("manifest.json"))?)?;
            Ok(StagedExtension {
                kind: ExtensionKind::Unpacked,
                path: temporary.keep().join("unpacked"),
                version,
                extension_id: None,
                sha256: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{rand::SystemRandom, signature::KeyPair};
    use std::{fs, io::Write};
    use zip::{write::SimpleFileOptions, ZipWriter};

    const MANIFEST: &[u8] = br#"{"manifest_version":3,"name":"Local fixture","version":"1.2.3"}"#;

    fn signed_package(extra: Option<&str>) -> (Vec<u8>, Vec<u8>) {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("manifest.json", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(MANIFEST).unwrap();
        if let Some(path) = extra {
            zip.start_file(path, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"unsafe entry").unwrap();
        }
        let archive = zip.finish().unwrap().into_inner();
        let rng = SystemRandom::new();
        let algorithm = &signature::ECDSA_P256_SHA256_ASN1_SIGNING;
        let private_key = signature::EcdsaKeyPair::generate_pkcs8(algorithm, &rng).unwrap();
        let key =
            signature::EcdsaKeyPair::from_pkcs8(algorithm, private_key.as_ref(), &rng).unwrap();
        let mut public_key =
            hex::decode("3059301306072a8648ce3d020106082a8648ce3d030107034200").unwrap();
        public_key.extend_from_slice(key.public_key().as_ref());
        let id = Sha256::digest(&public_key)[..16].to_vec();
        let signed = SignedData {
            crx_id: vec![id.clone()],
        }
        .encode_to_vec();
        let mut message = b"CRX3 SignedData\0".to_vec();
        message.extend_from_slice(&(signed.len() as u32).to_le_bytes());
        message.extend_from_slice(&signed);
        message.extend_from_slice(&archive);
        let proof = Proof {
            public_key: vec![public_key],
            signature: vec![key.sign(&rng, &message).unwrap().as_ref().to_vec()],
        };
        let header = CrxHeader {
            ec: vec![proof],
            signed: vec![signed],
            ..Default::default()
        }
        .encode_to_vec();
        let mut package = b"Cr24\x03\0\0\0".to_vec();
        package.extend_from_slice(&(header.len() as u32).to_le_bytes());
        package.extend_from_slice(&header);
        package.extend_from_slice(&archive);
        (package, id)
    }

    #[test]
    fn crx_verifies_identity_signature_and_path_layout() {
        let (mut bytes, id) = signed_package(None);
        let (extension_id, version) = verify_crx(&bytes).unwrap();
        assert_eq!(
            extension_id,
            hex::encode(id)
                .chars()
                .map(|digit| { char::from(b'a' + digit.to_digit(16).unwrap() as u8) })
                .collect::<String>()
        );
        assert_eq!(version, "1.2.3");
        *bytes.last_mut().unwrap() ^= 1;
        assert!(verify_crx(&bytes).is_err());
        for path in [
            "../escape.js",
            "folder/../../escape.js",
            "folder\\script.js",
            "Manifest.json",
        ] {
            assert!(verify_crx(&signed_package(Some(path)).0).is_err());
        }
    }

    #[test]
    fn upload_requires_the_local_signature_and_rejects_path_aliases() {
        use crate::catalog::PreparedUpload;
        use vanta_core::SdkError;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.crx");
        let (mut bytes, _) = signed_package(None);
        fs::write(&path, &bytes).unwrap();
        assert!(PreparedUpload::read(&path).is_ok());
        #[cfg(unix)]
        {
            let alias = directory.path().join("alias.crx");
            std::os::unix::fs::symlink(&path, &alias).unwrap();
            assert!(matches!(
                PreparedUpload::read(&alias),
                Err(SdkError::InvalidArgument)
            ));
        }

        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(matches!(
            PreparedUpload::read(&path),
            Err(SdkError::InvalidArgument)
        ));
        assert!(matches!(
            PreparedUpload::read(Path::new("fixture.crx")),
            Err(SdkError::InvalidArgument)
        ));
    }

    #[test]
    fn cache_digest_and_per_profile_copies() {
        let root = tempfile::tempdir().unwrap();
        let profiles = root.path().join("profiles");
        private_dir(&profiles).unwrap();
        let (bytes, _) = signed_package(None);
        let path = root.path().join("source.crx");
        fs::write(&path, &bytes).unwrap();
        let profile = Uuid::new_v4();
        let bad = ExtensionSource::Crx {
            path: path.clone(),
            sha256: Some("00".repeat(32)),
        };
        assert!(stage(&profiles, profile, &bad).is_err());
        let copies = profiles
            .join(profile.to_string())
            .join("vanta-extension-sources");
        assert_eq!(copies.read_dir().unwrap().count(), 0);
        let digest = hex::encode(Sha256::digest(&bytes));
        let good = ExtensionSource::Crx {
            path: path.clone(),
            sha256: Some(digest.clone()),
        };
        let first = stage(&profiles, profile, &good).unwrap();
        let second = stage(&profiles, Uuid::new_v4(), &good).unwrap();
        assert_ne!(first.path.parent(), second.path.parent());
        assert_eq!(stage(&profiles, profile, &good).unwrap().path, first.path);
        assert_eq!(copies.read_dir().unwrap().count(), 1);
        assert_eq!(first.extension_id, second.extension_id);
        assert_eq!(first.sha256, Some(digest));
        fs::remove_file(path).unwrap();
        assert_eq!(fs::read(first.path).unwrap(), bytes);
        assert_eq!(fs::read(second.path).unwrap(), bytes);
    }

    #[test]
    fn unpacked_is_copied_and_invalid_import_is_rolled_back() {
        let root = tempfile::tempdir().unwrap();
        let profiles = root.path().join("profiles");
        private_dir(&profiles).unwrap();
        let path = root.path().join("input");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("manifest.json"), MANIFEST).unwrap();
        fs::create_dir(path.join("worker")).unwrap();
        fs::write(path.join("worker/script.js"), b"// fixture").unwrap();
        let profile = Uuid::new_v4();
        let input = ExtensionSource::Unpacked { path: path.clone() };
        let staged = stage(&profiles, profile, &input).unwrap();
        fs::write(path.join("worker/script.js"), b"edited").unwrap();
        assert_eq!(
            fs::read(staged.path.join("worker/script.js")).unwrap(),
            b"// fixture"
        );
        fs::write(
            path.join("manifest.json"),
            br#"{"manifest_version":2,"name":"Old","version":"1"}"#,
        )
        .unwrap();
        assert!(stage(&profiles, profile, &input).is_err());
        assert_eq!(
            staged
                .path
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .read_dir()
                .unwrap()
                .count(),
            1
        );
        assert!(stage(&profiles, Uuid::nil(), &input).is_err());
        let cross_profile = ExtensionSource::Unpacked { path: staged.path };
        assert!(stage(&profiles, Uuid::new_v4(), &cross_profile).is_err());
        let contains_profiles = ExtensionSource::Unpacked {
            path: root.path().to_owned(),
        };
        assert!(stage(&profiles, Uuid::new_v4(), &contains_profiles).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_sources_and_profile_paths() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let profiles = root.path().join("profiles");
        private_dir(&profiles).unwrap();
        let path = root.path().join("input");
        fs::create_dir(&path).unwrap();
        let outside = root.path().join("other");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("manifest.json"), MANIFEST).unwrap();
        symlink(&outside, path.join("linked")).unwrap();
        fs::write(path.join("manifest.json"), MANIFEST).unwrap();
        let input = ExtensionSource::Unpacked { path: path.clone() };
        assert!(stage(&profiles, Uuid::new_v4(), &input).is_err());
        fs::remove_file(path.join("linked")).unwrap();
        let profile = Uuid::new_v4();
        symlink(&outside, profiles.join(profile.to_string())).unwrap();
        assert!(stage(&profiles, profile, &input).is_err());
        assert_eq!(outside.read_dir().unwrap().count(), 1);
    }
}
