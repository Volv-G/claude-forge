//! Windows Hello / PIN / fingerprint / face re-authentication through `UserConsentVerifier` (the primary method).
//!
//! The classic credential prompt cannot verify a Microsoft account or a PIN logon (`LogonUserW` wants the password),
//! the consent verifier can: it shows Windows' own "Verify it's you" prompt and accepts whatever the user signs in
//! with. The window-bound variant (`IUserConsentVerifierInterop`) is used so the prompt gets an owner window and comes
//! to the front; the plain `RequestVerificationAsync` of a background process often has no foreground to attach to.

use crate::reauth::Attempt;
use windows::core::{factory, HSTRING};
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::{
    IUserConsentVerifierInterop, RoInitialize, RO_INIT_MULTITHREADED,
};
use windows_future::IAsyncOperation;

fn init() {
    // S_FALSE / RPC_E_CHANGED_MODE (the thread already has an apartment) are fine: WinRT works in either.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
}

/// Can the consent verifier be used on this machine (Hello or a PIN is set up)? `Err` carries the reason and a code.
pub fn availability() -> Result<(), (i64, String)> {
    init();
    let op = UserConsentVerifier::CheckAvailabilityAsync().map_err(werr)?;
    let a = op.join().map_err(werr)?;
    if a == UserConsentVerifierAvailability::Available {
        return Ok(());
    }
    let reason = match a {
        UserConsentVerifierAvailability::DeviceNotPresent => {
            "no Windows Hello device or PIN is set up"
        }
        UserConsentVerifierAvailability::NotConfiguredForUser => {
            "Windows Hello or a PIN is not set up for this user"
        }
        UserConsentVerifierAvailability::DisabledByPolicy => "Windows Hello is disabled by policy",
        UserConsentVerifierAvailability::DeviceBusy => "the Windows Hello device is busy",
        _ => "Windows Hello is not available",
    };
    Err((
        a.0 as i64,
        format!(
            "{}: {reason}",
            crate::reauth::consent_availability_name(a.0)
        ),
    ))
}

fn werr(e: windows::core::Error) -> (i64, String) {
    (
        e.code().0 as i64,
        format!("{} (0x{:08X})", e.message(), e.code().0 as u32),
    )
}

/// Ask Windows to verify the user, with `owner` as the owner window of the prompt.
pub fn verify(owner: isize, message: &str) -> Attempt {
    init();
    let run = || -> windows::core::Result<UserConsentVerificationResult> {
        let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
        let op: IAsyncOperation<UserConsentVerificationResult> = unsafe {
            interop.RequestVerificationForWindowAsync(
                HWND(owner as *mut core::ffi::c_void),
                &HSTRING::from(message),
            )?
        };
        op.join()
    };
    match run() {
        Ok(r) => crate::reauth::classify_consent(r.0),
        Err(e) => {
            let (code, reason) = werr(e);
            Attempt::Unsupported { code, reason }
        }
    }
}
