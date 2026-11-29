//! Asks the user to confirm it's them with Windows Hello (their PIN, face or fingerprint) before
//! the settings window lists the games they hid.

/// Shows the Windows Hello prompt over `window` and waits for it. Blocks, so call it off the
/// main thread. `Ok` only once the user has verified.
#[cfg(windows)]
pub fn verify(window: isize, message: &str) -> Result<(), String> {
    use windows::core::{factory, HSTRING};
    use windows::Security::Credentials::UI::{UserConsentVerificationResult as Result_, UserConsentVerifier};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows_future::IAsyncOperation;

    let failed = |e: windows::core::Error| format!("Windows Hello could not start: {}", e.message());
    let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(failed)?;
    // SAFETY: `window` is the handle of a live window of this app, which owns the prompt.
    let operation: IAsyncOperation<Result_> = unsafe {
        interop.RequestVerificationForWindowAsync(HWND(window as *mut _), &HSTRING::from(message))
    }
    .map_err(failed)?;
    match operation.join().map_err(failed)? {
        Result_::Verified => Ok(()),
        Result_::Canceled => Err("Windows Hello was cancelled.".into()),
        Result_::NotConfiguredForUser | Result_::DeviceNotPresent => {
            Err("Set up a Windows Hello PIN in Windows Settings > Accounts > Sign-in options first.".into())
        }
        Result_::DisabledByPolicy => Err("Windows Hello is turned off on this PC by its administrator.".into()),
        Result_::RetriesExhausted => Err("Too many tries. Try again in a moment.".into()),
        Result_::DeviceBusy => Err("Windows Hello is busy. Try again in a moment.".into()),
        _ => Err("Windows Hello could not verify you.".into()),
    }
}

#[cfg(not(windows))]
pub fn verify(_window: isize, _message: &str) -> Result<(), String> {
    Err("Windows Hello is only available on Windows.".into())
}
