//! Values and keys under `HKEY_CURRENT_USER`: what the Explorer verbs
//! (`context_menu.rs`) and the handoff class (`handoff.rs`) write.
//!
//! Both go through [`RegistryStore`], so their tests use a memory stand-in.
//! [`Live`] is the real one: it refuses every key its owner did not name
//! before it calls Win32.

#[cfg(windows)]
use crate::win32::wide;

/// `name` empty is the key's default value. Keys are relative to HKCU.
pub trait RegistryStore {
    fn set_value(&mut self, key: &str, name: &str, value: &str) -> Result<(), String>;
    fn get_value(&self, key: &str, name: &str) -> Result<Option<String>, String>;
    fn delete_tree(&mut self, key: &str) -> Result<(), String>;
}

/// The real registry, narrowed to the keys one module owns.
#[cfg(windows)]
pub struct Live {
    /// Keys whose values may be read and written.
    pub may_use_value: fn(&str) -> bool,
    /// Keys that may be deleted, with everything under them.
    pub may_delete: fn(&str) -> bool,
}

#[cfg(windows)]
impl RegistryStore for Live {
    fn set_value(&mut self, key: &str, name: &str, value: &str) -> Result<(), String> {
        if !(self.may_use_value)(key) {
            return Err(format!("refusing to write HKCU\\{key}"));
        }
        set(key, name, value)
    }

    fn get_value(&self, key: &str, name: &str) -> Result<Option<String>, String> {
        if !(self.may_use_value)(key) {
            return Err(format!("refusing to read HKCU\\{key}"));
        }
        get(key, name)
    }

    fn delete_tree(&mut self, key: &str) -> Result<(), String> {
        if !(self.may_delete)(key) {
            return Err(format!("refusing to delete HKCU\\{key}"));
        }
        delete_tree(key)
    }
}

/// UTF-16LE bytes of a `REG_SZ`, including the terminating NUL. This is the
/// buffer [`set`] passes to `RegSetValueExW`.
pub fn reg_sz_bytes(value: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(value.len() * 2 + 2);
    for unit in value.encode_utf16().chain(Some(0)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// The string `RegQueryValueExW` would hand back from [`reg_sz_bytes`].
pub fn reg_sz_decode(bytes: &[u8]) -> Result<String, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err("REG_SZ length is not even".into());
    }
    let (chunks, _) = bytes.as_chunks::<2>();
    let mut units = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        units.push(u16::from_le_bytes(*chunk));
    }
    if units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16(&units).map_err(|_| "REG_SZ is not Unicode".into())
}

#[cfg(windows)]
struct OpenKey(windows_sys::Win32::System::Registry::HKEY);

#[cfg(windows)]
impl Drop for OpenKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was returned by RegCreateKeyExW and has not
            // been closed. RegCloseKey releases that one key.
            unsafe {
                windows_sys::Win32::System::Registry::RegCloseKey(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn set(key: &str, name: &str, value: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCreateKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_CREATE_SUB_KEY, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let mut current = HKEY_CURRENT_USER;
    let mut owned: Option<OpenKey> = None;
    for part in key.split('\\') {
        let part_w = wide(part);
        let mut opened = std::ptr::null_mut();
        // SAFETY: `part_w` is NUL-terminated and lives for the call. `current`
        // is HKEY_CURRENT_USER or a key opened earlier in this loop. The
        // security and disposition pointers are null, which the API allows.
        // On success `opened` is a new key the guard closes.
        let rc = unsafe {
            RegCreateKeyExW(
                current,
                part_w.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_CREATE_SUB_KEY | KEY_SET_VALUE,
                std::ptr::null(),
                &mut opened,
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("could not create HKCU\\{key} ({rc})"));
        }
        let next = OpenKey(opened);
        current = next.0;
        owned = Some(next);
    }
    let Some(opened) = owned else {
        return Err("empty registry key".into());
    };
    let name_w = wide(name);
    let data = reg_sz_bytes(value);
    let bytes = data.len() as u32;
    // SAFETY: `name_w` is NUL-terminated UTF-16 and `data` is the REG_SZ
    // bytes from `reg_sz_bytes` (UTF-16LE plus a NUL). Both live for the call.
    // `opened` is the key just created.
    let rc = unsafe { RegSetValueExW(opened.0, name_w.as_ptr(), 0, REG_SZ, data.as_ptr(), bytes) };
    if rc != ERROR_SUCCESS {
        return Err(format!("could not set HKCU\\{key} ({rc})"));
    }
    Ok(())
}

#[cfg(windows)]
fn get(key: &str, name: &str) -> Result<Option<String>, String> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ,
    };

    let key_w = wide(key);
    let mut opened = std::ptr::null_mut();
    // SAFETY: `key_w` is NUL-terminated and lives for the call. The root is
    // HKEY_CURRENT_USER. On success `opened` is a key the guard closes.
    // This opens; it does not create.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut opened,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(format!("could not open HKCU\\{key} ({rc})"));
    }
    let opened = OpenKey(opened);
    let name_w = wide(name);
    let mut kind = 0u32;
    let mut size = 0u32;
    // SAFETY: `name_w` is NUL-terminated and lives for the call. A null data
    // pointer asks for the size only. `opened` is the key just opened.
    let rc = unsafe {
        RegQueryValueExW(
            opened.0,
            name_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
        return Err(format!("could not read HKCU\\{key} ({rc})"));
    }
    if kind != REG_SZ || size > 64 * 1024 {
        return Ok(None);
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` has `size` bytes and lives for the call. `name_w` is the
    // same NUL-terminated name. The API writes at most `size` bytes.
    let rc = unsafe {
        RegQueryValueExW(
            opened.0,
            name_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut size,
        )
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(format!("could not read HKCU\\{key} ({rc})"));
    }
    let n = (size as usize).min(buf.len());
    reg_sz_decode(&buf[..n]).map(Some)
}

#[cfg(windows)]
fn delete_tree(key: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};

    let key_w = wide(key);
    // SAFETY: `key_w` is NUL-terminated and lives for the call. The root is
    // HKEY_CURRENT_USER, a predefined key this function does not close.
    // RegDeleteTreeW removes `key` and everything under it.
    let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key_w.as_ptr()) };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(format!("could not remove HKCU\\{key} ({rc})"))
    }
}

/// A registry for tests that lives in memory and counts its writes.
#[cfg(test)]
#[derive(Default, Debug)]
pub struct MemoryRegistry {
    pub values: std::collections::BTreeMap<(String, String), String>,
    pub writes: u32,
}

#[cfg(test)]
impl RegistryStore for MemoryRegistry {
    fn set_value(&mut self, key: &str, name: &str, value: &str) -> Result<(), String> {
        self.writes += 1;
        self.values
            .insert((key.to_string(), name.to_string()), value.to_string());
        Ok(())
    }

    fn get_value(&self, key: &str, name: &str) -> Result<Option<String>, String> {
        Ok(self
            .values
            .get(&(key.to_string(), name.to_string()))
            .cloned())
    }

    fn delete_tree(&mut self, key: &str) -> Result<(), String> {
        self.writes += 1;
        let prefix = format!(r"{key}\");
        self.values
            .retain(|(stored, _), _| stored != key && !stored.starts_with(&prefix));
        Ok(())
    }
}
