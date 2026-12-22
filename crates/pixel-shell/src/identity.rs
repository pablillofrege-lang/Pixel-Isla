//! Package identity detection for Windows notification mirroring.

use windows::Win32::{
    Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
    Storage::Packaging::Appx::GetCurrentPackageFullName,
};

#[must_use]
pub fn has_package_identity() -> bool {
    let mut length = 0u32;
    // SAFETY: Querying with length 0 and no buffer only asks Windows whether
    // the current process has package identity.
    let status = unsafe { GetCurrentPackageFullName(&mut length, None) };
    // APPMODEL_ERROR_NO_PACKAGE means the process runs without package identity.
    status != APPMODEL_ERROR_NO_PACKAGE
        && matches!(status, ERROR_INSUFFICIENT_BUFFER | ERROR_SUCCESS)
}
