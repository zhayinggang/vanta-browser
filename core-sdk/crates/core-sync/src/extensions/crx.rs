use crate::SdkError;
use prost::Message;
use ring::{digest, signature};
use serde::Deserialize;
use spki::{ObjectIdentifier, SubjectPublicKeyInfoRef};
use std::{
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
};
use zip::ZipArchive;

pub(super) const MAX_PACKAGE: u64 = 64 << 20;
const MAX_HEADER: usize = 1 << 20;
const MAX_MANIFEST: u64 = 1 << 20;
const MAX_PROOFS: usize = 32;
const RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const EC: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const P256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");

#[derive(Message)]
struct Header {
    #[prost(message, repeated, tag = "2")]
    rsa: Vec<Proof>,
    #[prost(message, repeated, tag = "3")]
    ec: Vec<Proof>,
    // Repeated scalar fields let us reject ambiguous duplicate values.
    #[prost(bytes, repeated, tag = "10000")]
    signed: Vec<Vec<u8>>,
}

#[derive(Message)]
struct Proof {
    #[prost(bytes, repeated, tag = "1")]
    key: Vec<Vec<u8>>,
    #[prost(bytes, repeated, tag = "2")]
    signature: Vec<Vec<u8>>,
}

#[derive(Message)]
struct SignedData {
    #[prost(bytes, repeated, tag = "1")]
    id: Vec<Vec<u8>>,
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| (b'a'..=b'p').contains(&byte))
}

pub(super) fn valid_version(version: &str) -> bool {
    let mut components = 0;
    let mut nonzero = false;
    for part in version.split('.') {
        components += 1;
        if components > 4
            || part.is_empty()
            || part.len() > 5
            || !part.bytes().all(|byte| byte.is_ascii_digit())
            || part.len() > 1 && part.starts_with('0')
        {
            return false;
        }
        let Ok(value) = part.parse::<u16>() else {
            return false;
        };
        nonzero |= value > 0;
    }
    nonzero
}

fn encode(bytes: &[u8], alphabet: &[u8; 16]) -> String {
    bytes
        .iter()
        .flat_map(|byte| {
            [
                alphabet[usize::from(byte >> 4)],
                alphabet[usize::from(byte & 15)],
            ]
        })
        .map(char::from)
        .collect()
}

pub(super) fn hex(bytes: &[u8]) -> String {
    encode(bytes, b"0123456789abcdef")
}

pub(super) fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn verify(
    file: &mut File,
    id: &str,
    version: &str,
    expected_hash: &str,
) -> Result<(), SdkError> {
    let size = file.metadata().map_err(|_| SdkError::StorageIoError)?.len();
    if !(13..=MAX_PACKAGE).contains(&size) {
        return Err(SdkError::CryptoError);
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|_| SdkError::StorageIoError)?;
    let mut start = [0u8; 12];
    file.read_exact(&mut start)
        .map_err(|_| SdkError::CryptoError)?;
    if start[..8] != *b"Cr24\x03\0\0\0" {
        return Err(SdkError::CryptoError);
    }
    let length =
        u32::from_le_bytes(start[8..].try_into().map_err(|_| SdkError::CryptoError)?) as usize;
    if length == 0 || length > MAX_HEADER || length as u64 >= size - 12 {
        return Err(SdkError::CryptoError);
    }
    let mut header_bytes = vec![0; length];
    file.read_exact(&mut header_bytes)
        .map_err(|_| SdkError::CryptoError)?;
    let header = Header::decode(header_bytes.as_slice()).map_err(|_| SdkError::CryptoError)?;
    let [signed] = header.signed.as_slice() else {
        return Err(SdkError::CryptoError);
    };
    let parsed = SignedData::decode(signed.as_slice()).map_err(|_| SdkError::CryptoError)?;
    let [signed_id] = parsed.id.as_slice() else {
        return Err(SdkError::CryptoError);
    };
    if signed_id.len() != 16
        || encode(signed_id, b"abcdefghijklmnop") != id
        || !(1..=MAX_PROOFS).contains(&(header.rsa.len() + header.ec.len()))
    {
        return Err(SdkError::CryptoError);
    }

    let archive_len = (size - 12 - length as u64) as usize;
    let mut message = Vec::with_capacity(20 + signed.len() + archive_len);
    message.extend_from_slice(b"CRX3 SignedData\0");
    message.extend_from_slice(&(signed.len() as u32).to_le_bytes());
    message.extend_from_slice(signed);
    let prefix = message.len();
    let bytes_read = file
        .take(archive_len as u64 + 1)
        .read_to_end(&mut message)
        .map_err(|_| SdkError::CryptoError)?;
    if bytes_read != archive_len {
        return Err(SdkError::CryptoError);
    }
    let archive = &message[prefix..];

    let mut sha = digest::Context::new(&digest::SHA256);
    sha.update(&start);
    sha.update(&header_bytes);
    sha.update(archive);
    if hex(sha.finish().as_ref()) != expected_hash {
        return Err(SdkError::CryptoError);
    }

    let mut matched = false;
    for (proof, rsa) in header
        .rsa
        .iter()
        .map(|proof| (proof, true))
        .chain(header.ec.iter().map(|proof| (proof, false)))
    {
        let key = verify_proof(proof, rsa, &message)?;
        matched |= &digest::digest(&digest::SHA256, key).as_ref()[..16] == signed_id.as_slice();
    }
    if !matched {
        return Err(SdkError::CryptoError);
    }
    verify_manifest(archive, version)
}

fn verify_proof<'a>(proof: &'a Proof, rsa: bool, message: &[u8]) -> Result<&'a [u8], SdkError> {
    let ([key], [signature]) = (proof.key.as_slice(), proof.signature.as_slice()) else {
        return Err(SdkError::CryptoError);
    };
    if key.is_empty() || key.len() > 8192 || signature.is_empty() || signature.len() > 1024 {
        return Err(SdkError::CryptoError);
    }
    let spki =
        SubjectPublicKeyInfoRef::try_from(key.as_slice()).map_err(|_| SdkError::CryptoError)?;
    let public_key = spki
        .subject_public_key
        .as_bytes()
        .ok_or(SdkError::CryptoError)?;
    let algorithm: &dyn signature::VerificationAlgorithm = match (rsa, spki.algorithm.oid) {
        (true, RSA) => &signature::RSA_PKCS1_2048_8192_SHA256,
        (false, EC) if spki.algorithm.parameters_oid() == Ok(P256) => {
            &signature::ECDSA_P256_SHA256_ASN1
        }
        _ => return Err(SdkError::CryptoError),
    };
    signature::UnparsedPublicKey::new(algorithm, public_key)
        .verify(message, signature)
        .map_err(|_| SdkError::CryptoError)?;
    Ok(key)
}

fn verify_manifest(archive: &[u8], version: &str) -> Result<(), SdkError> {
    #[derive(Deserialize)]
    struct Manifest {
        name: String,
        version: String,
        manifest_version: u32,
    }
    let mut zip = ZipArchive::new(Cursor::new(archive)).map_err(|_| SdkError::CryptoError)?;
    let start =
        usize::try_from(zip.central_directory_start()).map_err(|_| SdkError::CryptoError)?;
    if central_manifests(archive.get(start..).ok_or(SdkError::CryptoError)?) != Some(1) {
        return Err(SdkError::CryptoError);
    }
    let entry = zip
        .by_name("manifest.json")
        .map_err(|_| SdkError::CryptoError)?;
    if entry.name_raw() != b"manifest.json"
        || !entry.is_file()
        || entry.is_symlink()
        || entry.size() > MAX_MANIFEST
    {
        return Err(SdkError::CryptoError);
    }
    let mut bytes = Vec::new();
    entry
        .take(MAX_MANIFEST + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SdkError::CryptoError)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(SdkError::CryptoError);
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| SdkError::CryptoError)?;
    if manifest.manifest_version != 3
        || manifest.name.trim().is_empty()
        || manifest.version != version
        || !valid_version(&manifest.version)
    {
        return Err(SdkError::CryptoError);
    }
    Ok(())
}

// ZipArchive indexes entries by name. Count manifest records before relying on
// that lookup so a duplicate central-directory name cannot be hidden.
fn central_manifests(mut directory: &[u8]) -> Option<usize> {
    let mut count = 0;
    while directory.starts_with(b"PK\x01\x02") {
        let head = directory.get(..46)?;
        let field = |offset| u16::from_le_bytes([head[offset], head[offset + 1]]) as usize;
        let name_end = 46 + field(28);
        if directory.get(46..name_end)? == b"manifest.json" {
            count += 1;
        }
        directory = directory.get(name_end + field(30) + field(32)..)?;
    }
    Some(count)
}
