use super::*;

#[test]
fn wic_encodes_repeatedly_without_keeping_the_calling_threads_mta() {
    use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;

    std::thread::spawn(|| {
        let thumbnail = Thumbnail {
            bgr: vec![80; 12],
            width: 2,
            height: 2,
        };
        for _ in 0..4 {
            assert!(jpeg_bytes(&thumbnail).is_ok());
        }
        // SAFETY: a new test thread; explicitly initializes the STA after WIC returns.
        let status = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        assert!(
            status.is_ok(),
            "WIC left the thread in a different COM apartment"
        );
        // SAFETY: balances the successful STA initialization above.
        unsafe { CoUninitialize() };
    })
    .join()
    .unwrap();
}
