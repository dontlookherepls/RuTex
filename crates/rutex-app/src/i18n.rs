use std::ffi::{CStr, CString, c_char, c_ulong};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

unsafe extern "C" {
    fn gettext(msgid: *const c_char) -> *mut c_char;
    fn ngettext(msgid1: *const c_char, msgid2: *const c_char, n: c_ulong) -> *mut c_char;
    fn bindtextdomain(domainname: *const c_char, dirname: *const c_char) -> *mut c_char;
    fn bind_textdomain_codeset(domainname: *const c_char, codeset: *const c_char) -> *mut c_char;
    fn textdomain(domainname: *const c_char) -> *mut c_char;
    fn setlocale(category: i32, locale: *const c_char) -> *mut c_char;
}

#[cfg(target_os = "linux")]
const LC_ALL: i32 = 6;

static DOMAIN_C: OnceLock<CString> = OnceLock::new();
static LOCALE_DIR_C: OnceLock<CString> = OnceLock::new();

pub fn init() {
    #[cfg(target_os = "linux")]
    unsafe {
        let empty = b"\0";
        setlocale(LC_ALL, empty.as_ptr().cast());
    }
    let domain = DOMAIN_C.get_or_init(|| CString::new("rutex").expect("valid domain"));
    let Some(locale_dir) = locale_dir() else {
        return;
    };
    let Ok(locale_c) = CString::new(locale_dir.to_string_lossy().as_bytes()) else {
        return;
    };
    let locale_c = LOCALE_DIR_C.get_or_init(|| locale_c);
    unsafe {
        bindtextdomain(domain.as_ptr(), locale_c.as_ptr());
        let codeset = CString::new("UTF-8").expect("valid codeset");
        bind_textdomain_codeset(domain.as_ptr(), codeset.as_ptr());
        textdomain(domain.as_ptr());
    }
}

pub fn tr(message: &str) -> String {
    let Ok(c_message) = CString::new(message) else {
        return message.to_string();
    };
    let _domain = DOMAIN_C.get_or_init(|| CString::new("rutex").expect("valid domain"));
    unsafe {
        let translated = gettext(c_message.as_ptr());
        if translated.is_null() {
            message.to_string()
        } else {
            CStr::from_ptr(translated).to_string_lossy().into_owned()
        }
    }
}

pub fn tr_plural(singular: &str, plural: &str, count: usize) -> String {
    let fallback = if count == 1 { singular } else { plural };
    let (Ok(c_singular), Ok(c_plural)) = (CString::new(singular), CString::new(plural)) else {
        return fallback.to_string();
    };
    let _domain = DOMAIN_C.get_or_init(|| CString::new("rutex").expect("valid domain"));
    unsafe {
        let translated = ngettext(
            c_singular.as_ptr(),
            c_plural.as_ptr(),
            count.min(c_ulong::MAX as usize) as c_ulong,
        );
        if translated.is_null() {
            fallback.to_string()
        } else {
            CStr::from_ptr(translated).to_string_lossy().into_owned()
        }
    }
}

pub fn tr_plural_count(singular: &str, plural: &str, count: usize) -> String {
    tr_plural(singular, plural, count).replace("{count}", &count.to_string())
}

fn locale_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RUTEX_LOCALEDIR") {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            return Some(path);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let prefix = exe.parent()?.parent()?;
    let installed = prefix.join("share/locale");
    if installed.is_dir() {
        return Some(installed);
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/locale");
    dev.is_dir().then_some(dev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untranslated_message_returns_original_text() {
        assert_eq!(tr("Compile"), "Compile");
    }

    #[test]
    fn rejects_interior_nul_bytes() {
        assert_eq!(tr("bad\0message"), "bad\0message");
    }

    #[test]
    fn plural_count_uses_singular_and_plural_forms() {
        assert_eq!(
            tr_plural_count("{count} file", "{count} files", 1),
            "1 file"
        );
        assert_eq!(
            tr_plural_count("{count} file", "{count} files", 3),
            "3 files"
        );
        assert_eq!(tr_plural("child", "children", 2), "children");
    }
}
