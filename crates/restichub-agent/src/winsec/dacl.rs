use std::mem::{offset_of, size_of};
use windows_sys::Win32::Security::{IsValidSid, SID};

use super::*;

struct Ace<'a> {
    header: ACE_HEADER,
    bytes: &'a [u8],
}

impl Ace<'_> {
    fn allowed(&self) -> Result<(u32, PSID)> {
        if u32::from(self.header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
            bail!("the entry is not an access permit");
        }
        // SidStart only names the first DWORD. The SID spans the tail of the ACE (ADR-0048).
        let Some(bytes) = self.bytes.get(offset_of!(ACCESS_ALLOWED_ACE, SidStart)..) else {
            bail!("the access permit has no security identifier");
        };
        let prefix = offset_of!(SID, SubAuthority);
        if bytes.len() < prefix
            || bytes.len()
                < prefix + usize::from(bytes[offset_of!(SID, SubAuthorityCount)]) * size_of::<u32>()
        {
            bail!("the security identifier of the access permit is incomplete");
        }
        let sid = bytes.as_ptr().cast_mut().cast();
        // SAFETY: the ACE is DWORD-aligned and contains the header and all subauthorities.
        if unsafe { IsValidSid(sid) } == 0 || unsafe { GetLengthSid(sid) } as usize > bytes.len() {
            bail!("the security identifier of the access permit is invalid");
        }
        // SAFETY: Mask ends before SidStart. No reference narrows the variable-length ACE.
        let mut mask = unsafe { (*self.bytes.as_ptr().cast::<ACCESS_ALLOWED_ACE>()).Mask };
        // SAFETY: the mapping describes a file and mask is a local.
        unsafe { MapGenericMask(&mut mask, &file_generic_mapping()) };
        Ok((mask, sid))
    }
}

// The caller keeps the valid DACL alive and unchanged for the lifetime of the entries.
unsafe fn entries<'a>(dacl: *mut ACL) -> Result<impl Iterator<Item = Result<Ace<'a>>>> {
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: the DACL is a valid ACL and the out parameter is a local.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            std::ptr::addr_of_mut!(size).cast(),
            u32::try_from(std::mem::size_of::<ACL_SIZE_INFORMATION>())
                .context("the ACL size information is too large")?,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        bail!(
            "cannot read an access control list: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok((0..size.AceCount).map(move |index| {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: the DACL is valid and the index is inside the list.
        let ok = unsafe { GetAce(dacl, index, &mut ace) };
        if ok == 0 || ace.is_null() {
            bail!(
                "cannot read an access control entry: {}",
                std::io::Error::last_os_error()
            );
        }
        // SAFETY: every entry starts with an ACE_HEADER.
        let header = unsafe { *(ace as *const ACE_HEADER) };
        let len = usize::from(header.AceSize);
        if len < size_of::<ACE_HEADER>() {
            bail!("the access control entry is incomplete");
        }
        // SAFETY: GetAce returns an entry inside the valid DACL that the caller holds.
        let bytes = unsafe { std::slice::from_raw_parts(ace.cast::<u8>(), len) };
        Ok(Ace { header, bytes })
    }))
}

/// Returns the mask that a non-admin holds, or `None` when no entry grants it.
///
/// The mask is the granted part of `rights`, so a full control shows as `0x000d0156` against the
/// agent rights: every right of [`AGENT_RIGHTS`].
///
/// A missing DACL grants everyone full access, so it gives [`u32::MAX`]. An allow entry of a type
/// this module does not parse also gives [`u32::MAX`], because it may hold any right.
pub(super) fn first_foreign_grant(dacl: *mut ACL, rights: u32) -> Result<Option<u32>> {
    Ok(match foreign(dacl, rights)? {
        Foreign::Unknown => Some(u32::MAX),
        Foreign::None => None,
        Foreign::Grants(grants) => grants.first().map(|grant| grant.mask),
    })
}

/// Walks the DACL for the allow entries of another account, with their trustee and origin.
pub(super) fn foreign(dacl: *mut ACL, rights: u32) -> Result<Foreign> {
    if dacl.is_null() {
        return Ok(Foreign::Unknown);
    }
    let mut grants = Vec::new();
    // SAFETY: the security descriptor owns the DACL until this loop ends.
    for entry in unsafe { entries(dacl)? } {
        let entry = entry?;
        let header = entry.header;
        // An inherit-only entry does not apply to the object itself.
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        match u32::from(header.AceType) {
            ACCESS_ALLOWED_ACE_TYPE => {
                let (mask, sid) = entry.allowed()?;
                let granted = mask & rights;
                if granted != 0 && !is_trusted_sid(sid) {
                    grants.push(Grant {
                        sid: Sid::copy(sid).context("cannot copy a security identifier")?,
                        mask: granted,
                        inherited: u32::from(header.AceFlags) & INHERITED_ACE != 0,
                    });
                }
            }
            // An allow entry of a type this module does not parse may hold any right.
            ACCESS_ALLOWED_OBJECT_ACE_TYPE
            | ACCESS_ALLOWED_CALLBACK_ACE_TYPE
            | ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE => {
                return Ok(Foreign::Unknown);
            }
            ACCESS_DENIED_ACE_TYPE
            | ACCESS_DENIED_OBJECT_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_ACE_TYPE
            | ACCESS_DENIED_CALLBACK_OBJECT_ACE_TYPE
            | SYSTEM_AUDIT_ACE_TYPE
            | SYSTEM_AUDIT_OBJECT_ACE_TYPE
            | SYSTEM_ALARM_ACE_TYPE
            | SYSTEM_ALARM_OBJECT_ACE_TYPE
            | SYSTEM_MANDATORY_LABEL_ACE_TYPE
            | SYSTEM_RESOURCE_ATTRIBUTE_ACE_TYPE
            | SYSTEM_SCOPED_POLICY_ID_ACE_TYPE => {}
            // Unknown types fail closed.
            _ => {
                return Ok(Foreign::Unknown);
            }
        }
    }
    Ok(if grants.is_empty() {
        Foreign::None
    } else {
        Foreign::Grants(grants)
    })
}

/// Tells whether the DACL grants BUILTIN\Users the read and execute access that the program tree
/// carries (ADR-0048).
pub(super) fn grants_user_read(dacl: *mut ACL) -> Result<bool> {
    let Some(users) = sid_from_string("S-1-5-32-545") else {
        bail!("cannot build the Users identifier");
    };
    if dacl.is_null() {
        return Ok(false);
    }
    // SAFETY: the security descriptor owns the DACL until this loop ends.
    for entry in unsafe { entries(dacl)? } {
        let entry = entry?;
        let header = entry.header;
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
            || u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
        {
            continue;
        }
        let (mask, sid) = entry.allowed()?;
        // SAFETY: both pointers are valid security identifiers.
        if unsafe { EqualSid(sid, users.0) } != 0 && mask & USER_READ == USER_READ {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Removes the allow entries of `trustees` from the object of `handle`, and keeps every other entry
/// (ADR-0048).
///
/// The module rewrites the DACL instead of applying the descriptor of a whole tree, so an entry
/// that the checks allow, such as a read for Users, stays. The DACL stays protected, as the agent
/// makes it, so a new child inherits only the entries that remain.
pub(super) fn remove_permits(handle: HANDLE, trustees: &[Sid], removal: Removal) -> Result<bool> {
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut raw: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the handle is open with READ_CONTROL and the out parameters point to locals.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut raw,
        )
    };
    if status != ERROR_SUCCESS {
        bail!(
            "cannot read the access control: {}",
            std::io::Error::from_raw_os_error(status as i32)
        );
    }
    let _descriptor = OwnedDescriptor(raw);
    if dacl.is_null() {
        return Ok(false);
    }
    let mut kept: Vec<Vec<u8>> = Vec::new();
    let mut removed = false;
    // SAFETY: the security descriptor owns the DACL until this loop ends.
    for entry in unsafe { entries(dacl)? } {
        let entry = entry?;
        let header = entry.header;
        // An entry of a type this module does not parse is kept, so the checks keep their refusal.
        if u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE {
            let (_, sid) = entry.allowed()?;
            let inherited = u32::from(header.AceFlags) & INHERITED_ACE != 0;
            let wanted = removal == Removal::All || inherited;
            // SAFETY: both pointers are valid security identifiers.
            if wanted
                && trustees
                    .iter()
                    .any(|trustee| unsafe { EqualSid(sid, trustee.as_ptr()) } != 0)
            {
                removed = true;
                continue;
            }
        }
        let mut bytes = entry.bytes.to_vec();
        // `SetSecurityInfo` drops an inherited entry from a protected DACL, so a child that held
        // only inherited entries would end with an empty DACL that denies SYSTEM too.
        bytes[1] &= !(INHERITED_ACE as u8);
        kept.push(bytes);
    }
    if !removed {
        return Ok(false);
    }
    if kept.is_empty() {
        // An empty DACL would also deny access to SYSTEM.
        bail!("cannot remove the entry: no entry of the agent would stay");
    }
    let needed = std::mem::size_of::<ACL>() + kept.iter().map(Vec::len).sum::<usize>();
    // The ACL needs the alignment of its header, so the buffer counts in 32-bit units.
    let mut buffer = vec![0u32; needed.div_ceil(std::mem::size_of::<u32>())];
    let acl = buffer.as_mut_ptr().cast::<ACL>();
    let length = u32::try_from(buffer.len() * std::mem::size_of::<u32>())
        .context("the access control list is too large")?;
    // SAFETY: the buffer holds `length` bytes and is aligned for an ACL.
    let ok = unsafe { InitializeAcl(acl, length, ACL_REVISION) };
    if ok == 0 {
        bail!(
            "cannot build the access control list: {}",
            std::io::Error::last_os_error()
        );
    }
    for entry in &kept {
        let bytes = u32::try_from(entry.len()).context("the access control entry is too large")?;
        // SAFETY: the ACL has room for each kept entry, and each entry is a valid ACE.
        let ok = unsafe { AddAce(acl, ACL_REVISION, u32::MAX, entry.as_ptr().cast(), bytes) };
        if ok == 0 {
            bail!(
                "cannot build the access control list: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    let info = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    // SAFETY: the handle is open with WRITE_DAC and the ACL stays alive for the call.
    let status = unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            info,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            acl,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        bail!(
            "cannot set the access control: {}",
            std::io::Error::from_raw_os_error(status as i32)
        );
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    #[repr(align(4))]
    struct Aligned([u8; 24]);

    #[test]
    fn fr_ag_04_the_sid_must_fit_inside_the_permit() {
        let permit = Aligned([
            0, 0, 24, 0, 1, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0,
        ]);
        let mut ace = Ace {
            header: ACE_HEADER {
                AceType: 0,
                AceFlags: 0,
                AceSize: 24,
            },
            bytes: &permit.0,
        };
        let (mask, sid) = ace.allowed().expect("a complete permit");
        assert_eq!(mask, 1);
        let users = sid_from_string("S-1-5-32-545").expect("Users");
        // SAFETY: both identifiers are valid and their owners are alive.
        assert_ne!(unsafe { EqualSid(sid, users.0) }, 0);
        ace.header.AceSize = 20;
        ace.bytes = &permit.0[..20];
        assert!(ace.allowed().is_err());
    }
}
