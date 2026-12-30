//! Per-user Explorer "Open Bayan here".
//!
//! Two verbs, both under `HKEY_CURRENT_USER\Software\Classes`:
//! `Directory\shell\Bayan` (a folder icon) and
//! `Directory\Background\shell\Bayan` (the folder background). The command
//! is `"<exe>" -d "%V\."`. The `\.` keeps a drive root from ending in `\"`,
//! which Windows would hand the program as `C:"`.
//! Nothing here opens `HKEY_LOCAL_MACHINE` or asks for an administrator.
//!
//! Windows 11's top-level context menu only lists verbs from a package with
//! identity (MSIX, a later installer item). Until then this is the classic
//! entry under "Show more options".
//!
//! The writes go through [`RegistryStore`], so tests use a memory stand-in
//! and never touch the real registry. [`LIVE`] refuses any key that is not
//! one of the two verbs before it calls Win32.

use std::path::Path;

use crate::cli::exe_display;
#[cfg(any(windows, test))]
use crate::hkcu;
use crate::hkcu::RegistryStore;

/// The verb's text, in the interface language when it is written. A changed
/// language no longer matches [`menu_matches`], so the entry is rewritten.
pub fn menu_label() -> &'static str {
    crate::lang::tr("افتح بيان هنا", "Open Bayan here")
}

pub const REGISTERED_NOTE: &str = "\
أُضيف «افتح بيان هنا» للمستخدم الحالي.
Windows 11 shows it under \"Show more options\" until Bayan has package identity (MSIX).";

pub const REMOVED_NOTE: &str = "أُزيل «افتح بيان هنا» من قائمة المستكشف للمستخدم الحالي.";

const VERBS: [&str; 2] = [
    r"Software\Classes\Directory\shell\Bayan",
    r"Software\Classes\Directory\Background\shell\Bayan",
];

/// `"<exe>" -d "%V\."`. The exe is always quoted, including when it has no spaces.
/// `%V\.` is `C:\.` at a drive root and `C:\dir\.` anywhere else, never `"C:\"`.
pub fn context_menu_command(exe: &Path) -> Result<String, String> {
    let path = exe_display(exe)?;
    Ok(format!("\"{path}\" -d \"%V\\.\""))
}

/// The verb's icon: the exe, and the index of the letter the interface
/// language uses unless it is the exe's first icon.
fn menu_icon(exe: &Path) -> Result<String, String> {
    let exe = exe_display(exe)?;
    Ok(match crate::icon::Letter::of(crate::lang::get()).index() {
        0 => exe,
        index => format!("{exe},{index}"),
    })
}

pub fn register_with(store: &mut impl RegistryStore, exe: &Path) -> Result<(), String> {
    let command = context_menu_command(exe)?;
    let icon = menu_icon(exe)?;
    for verb in VERBS {
        store.set_value(verb, "", menu_label())?;
        store.set_value(verb, "Icon", &icon)?;
        let command_key = format!(r"{verb}\command");
        store.set_value(&command_key, "", &command)?;
    }
    Ok(())
}

pub fn unregister_with(store: &mut impl RegistryStore) -> Result<(), String> {
    for verb in VERBS {
        store.delete_tree(verb)?;
    }
    Ok(())
}

/// `true` when every verb already has this exe's label, icon and command.
fn menu_matches(store: &impl RegistryStore, exe: &Path) -> Result<bool, String> {
    let command = context_menu_command(exe)?;
    let icon = menu_icon(exe)?;
    for verb in VERBS {
        if store.get_value(verb, "")?.as_deref() != Some(menu_label()) {
            return Ok(false);
        }
        if store.get_value(verb, "Icon")?.as_deref() != Some(icon.as_str()) {
            return Ok(false);
        }
        let command_key = format!(r"{verb}\command");
        if store.get_value(&command_key, "")?.as_deref() != Some(command.as_str()) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn menu_present(store: &impl RegistryStore) -> Result<bool, String> {
    for verb in VERBS {
        if store.get_value(verb, "")?.is_some() {
            return Ok(true);
        }
        let command_key = format!(r"{verb}\command");
        if store.get_value(&command_key, "")?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Write or remove the menu. Returns whether the registry changed. A second
/// call with the same exe and flag does not write again.
pub fn sync_with(
    store: &mut impl RegistryStore,
    exe: &Path,
    enabled: bool,
) -> Result<bool, String> {
    if enabled {
        if menu_matches(store, exe)? {
            return Ok(false);
        }
        register_with(store, exe)?;
        Ok(true)
    } else if menu_present(store)? {
        unregister_with(store)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Installer and the explicit CLI flags call this. `enabled` writes the two
/// HKCU verbs; `false` deletes them. The command points at this process's exe.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe()
            .map_err(|error| format!("could not find bayan.exe: {error}"))?;
        let mut registry = LIVE;
        if enabled {
            register_with(&mut registry, &exe)
        } else {
            unregister_with(&mut registry)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("the Explorer context menu is an HKCU registration on Windows".into())
    }
}

/// What startup does with `explorer_context_menu`. Skips the write when the
/// verbs already say what this exe would write, or are already absent.
pub fn sync_enabled(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe()
            .map_err(|error| format!("could not find bayan.exe: {error}"))?;
        let mut registry = LIVE;
        sync_with(&mut registry, &exe, enabled).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("the Explorer context menu is an HKCU registration on Windows".into())
    }
}

/// A value key we are willing to write: a verb, or that verb's `command` subkey.
#[cfg(windows)]
fn allowed_value_key(key: &str) -> bool {
    VERBS.iter().any(|verb| {
        key == *verb
            || key
                .strip_prefix(verb)
                .is_some_and(|rest| rest == r"\command")
    })
}

/// A key we are willing to delete: the verb itself, which takes `command` with it.
#[cfg(windows)]
fn allowed_delete_key(key: &str) -> bool {
    VERBS.contains(&key)
}

/// The real registry, for this module's keys only.
#[cfg(windows)]
const LIVE: hkcu::Live = hkcu::Live {
    may_use_value: allowed_value_key,
    may_delete: allowed_delete_key,
};

#[cfg(test)]
mod tests {
    use crate::hkcu::MemoryRegistry;

    use super::*;

    #[test]
    fn the_command_string_quotes_spaces_and_arabic() {
        let spaced = context_menu_command(Path::new(r"C:\Program Files\Bayan\bayan.exe")).unwrap();
        assert_eq!(spaced, r#""C:\Program Files\Bayan\bayan.exe" -d "%V\.""#);
        let arabic = context_menu_command(Path::new(r"D:\مجلد بيان\bayan.exe")).unwrap();
        assert_eq!(arabic, "\"D:\\مجلد بيان\\bayan.exe\" -d \"%V\\.\"");
        let plain = context_menu_command(Path::new(r"C:\bayan.exe")).unwrap();
        assert_eq!(plain, r#""C:\bayan.exe" -d "%V\.""#);
    }

    #[test]
    fn the_arabic_label_round_trips_through_reg_sz_bytes() {
        assert_eq!(menu_label(), "افتح بيان هنا");
        let bytes = hkcu::reg_sz_bytes(menu_label());
        assert_eq!(bytes.len() % 2, 0);
        assert_eq!(&bytes[bytes.len() - 2..], &[0, 0], "REG_SZ ends with a NUL");
        assert_eq!(hkcu::reg_sz_decode(&bytes).unwrap(), menu_label());
        // U+0627 ALEF is the first letter, stored little-endian.
        assert_eq!(&bytes[..2], &('ا' as u16).to_le_bytes());
    }

    #[test]
    fn sync_skips_a_second_write_when_the_menu_already_matches() {
        let exe = Path::new(r"C:\Program Files\بيان\bayan.exe");
        let mut store = MemoryRegistry::default();
        assert!(!sync_with(&mut store, exe, false).unwrap());
        assert_eq!(store.writes, 0, "an absent menu is not deleted again");
        assert!(sync_with(&mut store, exe, true).unwrap());
        let writes = store.writes;
        assert!(writes > 0);
        assert!(!sync_with(&mut store, exe, true).unwrap());
        assert_eq!(store.writes, writes, "a matching menu is not rewritten");
        assert!(sync_with(&mut store, Path::new(r"D:\bayan.exe"), true).unwrap());
        assert!(store.writes > writes);
        assert!(sync_with(&mut store, exe, false).unwrap());
        let after_delete = store.writes;
        assert!(store.values.is_empty());
        assert!(!sync_with(&mut store, exe, false).unwrap());
        assert_eq!(store.writes, after_delete);
    }

    #[test]
    fn the_menu_icon_follows_the_interface_language() {
        use crate::lang::{set, Lang};
        let exe = Path::new(r"C:\Bayan\bayan.exe");
        set(Lang::En);
        assert_eq!(menu_icon(exe).unwrap(), r"C:\Bayan\bayan.exe,1");
        set(Lang::Ar);
        assert_eq!(menu_icon(exe).unwrap(), r"C:\Bayan\bayan.exe");
    }

    #[test]
    fn register_writes_both_hkcu_verbs_and_unregister_removes_them() {
        let exe = Path::new(r"C:\Program Files\بيان\bayan.exe");
        let command = context_menu_command(exe).unwrap();
        let mut store = MemoryRegistry::default();
        register_with(&mut store, exe).unwrap();

        for verb in VERBS {
            assert_eq!(
                store
                    .values
                    .get(&(verb.to_string(), String::new()))
                    .map(String::as_str),
                Some(menu_label()),
                "{verb}"
            );
            assert_eq!(
                store
                    .values
                    .get(&(verb.to_string(), "Icon".to_string()))
                    .map(String::as_str),
                Some(r"C:\Program Files\بيان\bayan.exe"),
                "{verb}"
            );
            let command_key = format!(r"{verb}\command");
            assert_eq!(
                store
                    .values
                    .get(&(command_key, String::new()))
                    .map(String::as_str),
                Some(command.as_str()),
                "{verb}"
            );
        }
        assert!(
            store.values.keys().all(|(key, _)| {
                key.starts_with(r"Software\Classes\Directory\") && !key.contains("HKLM")
            }),
            "registration stays under the two HKCU directory verbs"
        );
        assert_eq!(store.values.len(), 6);

        unregister_with(&mut store).unwrap();
        assert!(store.values.is_empty());
        // removing an entry that is already gone is not an error
        unregister_with(&mut store).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_live_store_refuses_anything_outside_the_two_verbs() {
        let mut registry = LIVE;
        for key in [
            r"HKLM\Software\Classes\Directory\shell\Bayan",
            r"Software\Classes\Directory\shell\Other",
            r"Software\Classes\*\shell\Bayan",
            r"Software\Classes\Directory\shell\Bayan\command\extra",
            r"SOFTWARE\Classes\Directory\shell\Bayan",
        ] {
            assert!(registry.set_value(key, "", "x").is_err(), "{key}");
            assert!(registry.get_value(key, "").is_err(), "{key}");
            assert!(registry.delete_tree(key).is_err(), "{key}");
        }
        // `command` is written, not deleted on its own: deleting the verb
        // takes it. This must fail before any real registry call.
        assert!(registry
            .delete_tree(r"Software\Classes\Directory\shell\Bayan\command")
            .is_err());
        assert!(allowed_value_key(r"Software\Classes\Directory\shell\Bayan"));
        assert!(allowed_value_key(
            r"Software\Classes\Directory\Background\shell\Bayan\command"
        ));
        assert!(allowed_delete_key(
            r"Software\Classes\Directory\Background\shell\Bayan"
        ));
        assert!(!allowed_delete_key(
            r"Software\Classes\Directory\shell\Bayan\command"
        ));
    }
}
