//! Export the allowlisted Crashpad summary originally exercised by crashpad.py.

use crate::platform::{denied, is_link, open_regular_file, private_dir};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};
use uuid::Uuid;
use zip::{write::SimpleFileOptions, ZipWriter};

const MAX_REPORTS: u32 = 1_000;
const HEADER_SIZE: u64 = 32;
const DIRECTORY_ENTRY_SIZE: u64 = 12;

type Signature = (&'static str, &'static str, &'static str);

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn read_at<const N: usize>(dump: &mut File, offset: u64) -> io::Result<[u8; N]> {
    let mut fields = [0; N];
    dump.seek(SeekFrom::Start(offset))?;
    dump.read_exact(&mut fields)?;
    Ok(fields)
}

fn u32_le(fields: &[u8]) -> u32 {
    u32::from_le_bytes(fields.try_into().unwrap())
}

fn signature(path: &Path) -> io::Result<Signature> {
    let mut dump = open_regular_file(path)?;
    let length = dump.metadata()?.len();
    let header = read_at::<32>(&mut dump, 0)?;
    let count = u64::from(u32_le(&header[8..12]));
    let directory = u64::from(u32_le(&header[12..16]));
    let end = directory + count * DIRECTORY_ENTRY_SIZE;
    if &header[..4] != b"MDMP"
        || u32_le(&header[4..8]) & 0xffff != 0xa793
        || !(1..=128).contains(&count)
        || directory < HEADER_SIZE
        || end > length
    {
        return Err(invalid());
    }

    let (mut exception, mut system) = (None, None);
    for index in 0..count {
        let entry = read_at::<12>(&mut dump, directory + index * DIRECTORY_ENTRY_SIZE)?;
        let (stream, minimum) = match u32_le(&entry[..4]) {
            6 => (&mut exception, 168),
            7 => (&mut system, 56),
            _ => continue,
        };
        let size = u64::from(u32_le(&entry[4..8]));
        let offset = u64::from(u32_le(&entry[8..12]));
        if stream.is_some() || size < minimum || offset < end || offset + size > length {
            return Err(invalid());
        }
        *stream = Some(offset);
    }
    let info = read_at::<24>(&mut dump, system.ok_or_else(invalid)?)?;
    let code = u32::from_le_bytes(read_at::<4>(&mut dump, exception.ok_or_else(invalid)? + 8)?);
    let architecture = match u16::from_le_bytes([info[0], info[1]]) {
        0 => "x86",
        5 => "arm",
        9 => "x86_64",
        12 | 0x8003 => "arm64",
        _ => "other",
    };
    let platform = u32_le(&info[20..24]);
    let exception = match (platform, code) {
        (0x8101, 1) | (0x8201, 11) => "bad_access",
        (0x8101, 2) | (0x8201, 4) | (2, 0xc000001d) => "bad_instruction",
        (0x8101, 3) => "arithmetic",
        (0x8101, 5) => "software",
        (0x8101, 6) | (0x8201, 5) | (2, 0x80000003) => "breakpoint",
        (0x8101, 10) => "crash",
        (0x8101, 11) => "resource",
        (0x8101, 12) => "guard",
        (0x8201, 6) => "abort",
        (2, 0xc0000005) => "access_violation",
        (2, 0xc00000fd) => "stack_overflow",
        _ => "other",
    };
    let platform = match platform {
        2 => "windows",
        0x8101 => "macos",
        0x8201 => "linux",
        _ => "other",
    };
    Ok((platform, architecture, exception))
}

pub(crate) fn is_directory(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(info) => Ok(info.is_dir() && !is_link(&info)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Default)]
pub(crate) struct Summary {
    counts: BTreeMap<Signature, u32>,
    included_reports: u32,
    filtered_reports: u32,
}

#[derive(Serialize)]
struct Crash {
    platform: &'static str,
    architecture: &'static str,
    exception: &'static str,
    count: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Export {
    pub path_summary: String,
    included_reports: u32,
    filtered_reports: u32,
}

impl Summary {
    pub(crate) fn collect(&mut self, database: &Path) -> io::Result<()> {
        if !is_directory(database)? {
            return Err(denied());
        }
        // Crashpad only publishes complete reports into these directories.
        for name in ["pending", "completed", "reports"] {
            let directory = database.join(name);
            if !is_directory(&directory)? {
                continue;
            }
            for entry in directory.read_dir()? {
                let path = entry?.path();
                if path.extension().is_none_or(|ext| ext != "dmp") {
                    continue;
                }
                if self.included_reports + self.filtered_reports == MAX_REPORTS {
                    return Err(invalid());
                }
                match signature(&path) {
                    Ok(key) => {
                        *self.counts.entry(key).or_default() += 1;
                        self.included_reports += 1;
                    }
                    Err(_) => self.filtered_reports += 1,
                }
            }
        }
        Ok(())
    }

    fn write_zip(&self, output: &Path) -> io::Result<()> {
        let crashes: Vec<_> = self
            .counts
            .iter()
            .map(|(&(platform, architecture, exception), &count)| Crash {
                platform,
                architecture,
                exception,
                count,
            })
            .collect();
        let parent = output.parent().ok_or_else(denied)?;
        let mut temporary = tempfile::NamedTempFile::new_in(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?;
        let mut zip = ZipWriter::new(temporary.as_file_mut());
        zip.start_file("summary.json", SimpleFileOptions::default())?;
        serde_json::to_writer(
            &mut zip,
            &serde_json::json!({
                "schema_version": 1,
                "crashes": crashes,
                "unreadable_reports": self.filtered_reports,
            }),
        )?;
        zip.finish()?.sync_all()?;
        temporary.persist_noclobber(output)?;
        Ok(())
    }

    pub(crate) fn export(&self, ipc_root: &Path) -> io::Result<Export> {
        let directory = ipc_root.join("diagnostics");
        private_dir(&directory)?;
        let name = format!("vanta-diagnostics-{}.zip", Uuid::new_v4().simple());
        self.write_zip(&directory.join(&name))?;
        Ok(Export {
            path_summary: format!("diagnostics/{name}"),
            included_reports: self.included_reports,
            filtered_reports: self.filtered_reports,
        })
    }
}

/// Local CLI entry point for exporting a database explicitly selected by its owner.
pub fn export_database(database: &Path, output: &Path) -> io::Result<()> {
    let mut summary = Summary::default();
    summary.collect(database)?;
    summary.write_zip(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{Mode, Profiles};
    use std::fs;
    use zip::ZipArchive;

    fn dump(platform: u32, architecture: u16, exception: u32) -> Vec<u8> {
        let mut bytes = vec![0; 280];
        bytes[..4].copy_from_slice(b"MDMP");
        for (offset, word) in [
            (4, 0xa793_u32),
            (8, 2),
            (12, 32),
            (32, 7),
            (36, 56),
            (40, 56),
            (44, 6),
            (48, 168),
            (52, 112),
            (76, platform),
            (120, exception),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes[56..58].copy_from_slice(&architecture.to_le_bytes());
        bytes
    }

    #[test]
    fn archive_contains_only_allowlisted_counts_and_will_not_replace_an_export() {
        let root = tempfile::tempdir().unwrap();
        let pending = root.path().join("pending");
        fs::create_dir(&pending).unwrap();
        let raw = pending.join("credential-as-filename.dmp");
        let mut bytes = dump(0x8101, 12, 6);
        bytes.extend_from_slice(b"https://private.test/path?token=secret");
        fs::write(&raw, &bytes).unwrap();
        fs::write(pending.join("unknown.dmp"), dump(1024, 2048, 4096)).unwrap();
        bytes[52..56].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(pending.join("invalid.dmp"), &bytes).unwrap();
        fs::write(pending.join("annotations.json"), b"private notes").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(raw, pending.join("linked.dmp")).unwrap();

        let output = root.path().join("export.zip");
        export_database(root.path(), &output).unwrap();
        let original = fs::read(&output).unwrap();
        let mut archive = ZipArchive::new(io::Cursor::new(&original)).unwrap();
        assert_eq!(archive.len(), 1);
        let mut record = archive.by_name("summary.json").unwrap();
        let summary: serde_json::Value = serde_json::from_reader(&mut record).unwrap();
        assert_eq!(
            summary,
            serde_json::json!({
                "schema_version": 1,
                "crashes": [
                    {"platform":"macos","architecture":"arm64","exception":"breakpoint","count":1},
                    {"platform":"other","architecture":"other","exception":"other","count":1},
                ],
                "unreadable_reports": if cfg!(unix) { 2 } else { 1 },
            })
        );
        assert!(export_database(root.path(), &output).is_err());
        assert_eq!(fs::read(output).unwrap(), original);
    }

    #[test]
    fn export_reads_local_and_current_account_profiles_only() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("profiles");
        let binary = std::env::current_exe().unwrap();
        let profiles = Profiles::new(root.clone(), binary.clone(), Mode::Custom, binary).unwrap();
        let current = Uuid::new_v4();
        for account in [None, Some(current), Some(Uuid::new_v4())] {
            let id = Uuid::new_v4();
            profiles
                .allow_profile(id, account, account.is_some())
                .unwrap();
            let pending = root.join(id.to_string()).join("Crashpad/pending");
            fs::create_dir_all(&pending).unwrap();
            fs::write(pending.join("report.dmp"), dump(0x8101, 12, 6)).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(
                pending.parent().unwrap().parent().unwrap(),
                root.join(Uuid::new_v4().to_string()),
            )
            .unwrap();
        }
        let local = profiles.diagnostic_summary(None).unwrap();
        assert_eq!(local.included_reports, 1);
        let active = profiles.diagnostic_summary(Some(current)).unwrap();
        assert_eq!(active.included_reports, 2);
        let a = active.export(scratch.path()).unwrap();
        let b = active.export(scratch.path()).unwrap();
        assert_ne!(a.path_summary, b.path_summary);
        assert_eq!(a.filtered_reports, 0);
    }

    #[test]
    fn report_limit_aborts_before_creating_an_archive() {
        let root = tempfile::tempdir().unwrap();
        let reports = root.path().join("reports");
        fs::create_dir(&reports).unwrap();
        for n in 0..=MAX_REPORTS {
            fs::write(reports.join(format!("{n}.dmp")), []).unwrap();
        }
        let output = root.path().join("export.zip");
        assert!(export_database(root.path(), &output).is_err());
        assert!(!output.exists());
    }
}
