//! Keeping a saved login unreadable to other people and other devices. Windows ties it to the user's account
//! (DPAPI), Android to a key in the phone's key store that cannot leave it, a Mac to a key in the user's Keychain.
//! Nothing is saved where none of these works.
#[cfg(windows)]
mod system {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    fn run(data: &[u8], seal: bool) -> Option<Vec<u8>> {
        let from = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut to = CRYPT_INTEGER_BLOB::default();
        // The answer is Windows' own memory: copy it, then clear it and give it back.
        unsafe {
            if seal {
                CryptProtectData(
                    &from,
                    None,
                    None,
                    None,
                    None,
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut to,
                )
            } else {
                CryptUnprotectData(
                    &from,
                    None,
                    None,
                    None,
                    None,
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut to,
                )
            }
            .ok()?;
            let made = std::slice::from_raw_parts_mut(to.pbData, to.cbData as usize);
            let out = made.to_vec();
            made.fill(0);
            LocalFree(Some(HLOCAL(to.pbData.cast())));
            Some(out)
        }
    }
    pub fn seal(data: &[u8]) -> Option<Vec<u8>> {
        run(data, true)
    }
    pub fn open(data: &[u8]) -> Option<Vec<u8>> {
        run(data, false)
    }
}
#[cfg(target_os = "android")]
use crate::android::vault as system;
#[cfg(target_os = "macos")]
mod system {
    use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
    use std::sync::OnceLock;
    /// Read once: macOS may ask the user first, and a refusal holds until V380 for Mac starts again.
    fn key() -> Option<&'static LessSafeKey> {
        static KEY: OnceLock<Option<LessSafeKey>> = OnceLock::new();
        KEY.get_or_init(|| {
            Some(LessSafeKey::new(
                UnboundKey::new(&AES_256_GCM, &secret()?).ok()?,
            ))
        })
        .as_ref()
    }
    /// Tests leave the user's Keychain alone.
    #[cfg(test)]
    fn secret() -> Option<Vec<u8>> {
        Some(crate::util::random::<32>().to_vec())
    }
    #[cfg(not(test))]
    fn secret() -> Option<Vec<u8>> {
        keychain("V380ForMac")
    }
    /// The key kept under this name, made the first time.
    pub(super) fn keychain(service: &str) -> Option<Vec<u8>> {
        use security_framework::passwords::{get_generic_password, set_generic_password};
        const ACCOUNT: &str = "V380 login key";
        const MISSING: i32 = -25300;
        match get_generic_password(service, ACCOUNT) {
            Ok(key) => Some(key),
            // Only when there is none: a new key would make what is saved already unreadable.
            Err(e) if e.code() == MISSING => {
                let key = crate::util::random::<32>().to_vec();
                set_generic_password(service, ACCOUNT, &key).ok()?;
                Some(key)
            }
            Err(_) => None,
        }
    }
    pub fn seal(data: &[u8]) -> Option<Vec<u8>> {
        let nonce = crate::util::random::<NONCE_LEN>();
        let mut sealed = data.to_vec();
        key()?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::empty(),
                &mut sealed,
            )
            .ok()?;
        Some([&nonce[..], &sealed].concat())
    }
    pub fn open(data: &[u8]) -> Option<Vec<u8>> {
        let (nonce, sealed) = data.split_first_chunk::<NONCE_LEN>()?;
        let mut plain = sealed.to_vec();
        let size = key()?
            .open_in_place(
                Nonce::assume_unique_for_key(*nonce),
                Aad::empty(),
                &mut plain,
            )
            .ok()?
            .len();
        plain.truncate(size);
        Some(plain)
    }
}
#[cfg(not(any(windows, target_os = "android", target_os = "macos")))]
mod system {
    pub fn seal(_: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn open(_: &[u8]) -> Option<Vec<u8>> {
        None
    }
}
pub use system::{open, seal};

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    /// Uses the real Keychain, under a name of its own: cargo test --lib vault -- --ignored
    #[test]
    #[ignore]
    #[cfg(target_os = "macos")]
    fn keychain() {
        let name = format!(
            "V380ForMac-test-{}",
            crate::util::hex(&crate::util::random::<4>())
        );
        let key = super::system::keychain(&name).unwrap();
        assert_eq!(super::system::keychain(&name).unwrap(), key);
        security_framework::passwords::delete_generic_password(&name, "V380 login key").unwrap();
    }
    #[test]
    fn round_trip() {
        let sealed = super::seal(b"a secret").unwrap();
        assert!(!sealed.windows(8).any(|w| w == b"a secret"));
        assert_eq!(super::open(&sealed).unwrap(), b"a secret");
        let mut broken = sealed.clone();
        let middle = broken.len() / 2;
        broken[middle] ^= 1;
        assert!(super::open(&broken).is_none());
    }
}
