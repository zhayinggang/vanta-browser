use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use vanta_core::{SdkError, SecureStorageProvider};

pub struct Vault {
    #[cfg(windows)]
    directory: PathBuf,
    service: String,
}

impl Vault {
    pub fn new(root: &Path) -> std::io::Result<Self> {
        let directory: PathBuf = root.join("credentials");
        crate::platform::private_dir(&directory)?;
        let scope = hex::encode(Sha256::digest(
            root.canonicalize()?.to_string_lossy().as_bytes(),
        ));
        Ok(Self {
            #[cfg(windows)]
            directory,
            service: format!("io.vanta.daemon.{scope}"),
        })
    }
}

impl SecureStorageProvider for Vault {
    fn get_secret(&self, key: String) -> Result<Option<Vec<u8>>, SdkError> {
        #[cfg(target_os = "macos")]
        {
            match security_framework::passwords::get_generic_password(&self.service, &key) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.code() == -25300 => Ok(None),
                Err(_) => Err(SdkError::CryptoError),
            }
        }
        #[cfg(windows)]
        {
            match std::fs::read(self.path(&key)) {
                Ok(cipher) => crate::platform::win::dpapi(&cipher, false)
                    .map(Some)
                    .map_err(|_| SdkError::CryptoError),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(_) => Err(SdkError::StorageIoError),
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = key;
            Err(SdkError::Unavailable)
        }
    }

    fn set_secret(&self, key: String, val: Vec<u8>) -> Result<(), SdkError> {
        #[cfg(target_os = "macos")]
        {
            security_framework::passwords::set_generic_password(&self.service, &key, &val)
                .map_err(|_| SdkError::CryptoError)
        }
        #[cfg(windows)]
        {
            let cipher =
                crate::platform::win::dpapi(&val, true).map_err(|_| SdkError::CryptoError)?;
            crate::platform::atomic_write(&self.path(&key), &cipher)
                .map_err(|_| SdkError::StorageIoError)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (key, val);
            Err(SdkError::Unavailable)
        }
    }

    fn delete_secret(&self, key: String) -> Result<(), SdkError> {
        #[cfg(target_os = "macos")]
        {
            match security_framework::passwords::delete_generic_password(&self.service, &key) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == -25300 => Ok(()),
                Err(_) => Err(SdkError::CryptoError),
            }
        }
        #[cfg(windows)]
        {
            match std::fs::remove_file(self.path(&key)) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(SdkError::StorageIoError),
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = key;
            Err(SdkError::Unavailable)
        }
    }
}

#[cfg(windows)]
impl Vault {
    fn path(&self, key: &str) -> PathBuf {
        self.directory.join(hex::encode(Sha256::digest(format!(
            "{}:{key}",
            self.service
        ))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_store_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        let vault = Vault::new(dir.path()).unwrap();
        let other = Vault::new(other_dir.path()).unwrap();
        let key = uuid::Uuid::new_v4().to_string();
        assert!(vault.get_secret(key.clone()).unwrap().is_none());
        vault.set_secret(key.clone(), vec![0, 42, 255]).unwrap();
        assert!(other.get_secret(key.clone()).unwrap().is_none());
        other.delete_secret(key.clone()).unwrap();
        assert_eq!(
            vault.get_secret(key.clone()).unwrap(),
            Some(vec![0, 42, 255])
        );
        vault.delete_secret(key.clone()).unwrap();
        assert!(vault.get_secret(key).unwrap().is_none());
    }
}
