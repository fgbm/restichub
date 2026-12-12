use super::*;
use std::sync::LazyLock;

/// The security identifiers that may own or change the agent: SYSTEM, BUILTIN\Administrators and
/// the TrustedInstaller service account that the Windows installer uses.
const TRUSTED_SIDS: [&str; 3] = [
    "S-1-5-18",
    "S-1-5-32-544",
    // The TrustedInstaller service account of the Windows installer.
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
];

/// Owns a security identifier and frees it on drop.
pub(super) struct OwnedSid(pub(super) PSID);

impl Drop for OwnedSid {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0 as HLOCAL) };
        }
    }
}

/// A security identifier that the module owns, copied out of a DACL.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Sid(Vec<u32>);

impl Sid {
    pub(super) fn copy(sid: PSID) -> Result<Self> {
        if sid.is_null() {
            bail!("an access control entry holds no security identifier");
        }
        // SAFETY: the caller passes a security identifier of a valid DACL.
        let length = unsafe { GetLengthSid(sid) };
        if length == 0 {
            bail!("an access control entry holds no security identifier");
        }
        let words = usize::try_from(length)? / size_of::<u32>();
        // SAFETY: a valid SID has a DWORD header and a whole number of DWORDs.
        let bytes = unsafe { std::slice::from_raw_parts(sid.cast::<u32>(), words) };
        Ok(Self(bytes.to_vec()))
    }

    pub(crate) fn as_ptr(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }

    /// Gives the form `S-1-5-21-…`.
    pub(crate) fn text(&self) -> Option<String> {
        let mut raw: *mut u16 = std::ptr::null_mut();
        // SAFETY: the identifier is valid and the out parameter is a local.
        let ok = unsafe { ConvertSidToStringSidW(self.as_ptr(), &mut raw) };
        if ok == 0 || raw.is_null() {
            return None;
        }
        let mut length = 0usize;
        // SAFETY: the string ends with a NUL.
        while unsafe { *raw.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: the range is inside the string that the call allocated.
        let text = unsafe { std::slice::from_raw_parts(raw, length) };
        let text = String::from_utf16(text).ok();
        // SAFETY: the string comes from the call above and is freed once.
        unsafe { LocalFree(raw as HLOCAL) };
        text
    }
}

pub(super) fn is_trusted_sid(sid: PSID) -> bool {
    static TRUSTED: LazyLock<[Option<Sid>; TRUSTED_SIDS.len()]> =
        LazyLock::new(|| TRUSTED_SIDS.map(|text| Sid::copy(sid_from_string(text)?.0).ok()));
    TRUSTED.iter().flatten().any(|trusted| {
        // SAFETY: both pointers are valid security identifiers.
        unsafe { EqualSid(sid, trusted.as_ptr()) != 0 }
    })
}

pub(super) fn sid_from_string(text: &str) -> Option<OwnedSid> {
    let wide = wide_string(text);
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: the text is a null-terminated UTF-16 string and the out parameter is a local.
    let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) };
    if ok == 0 || sid.is_null() {
        None
    } else {
        Some(OwnedSid(sid))
    }
}
