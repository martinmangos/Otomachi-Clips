use super::*;

const CTRL_SHIFT: u32 = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;

#[test]
fn parses_ctrl_shift_f9() {
    assert_eq!(
        parse_combo("Ctrl+Shift+F9").unwrap(),
        Combo {
            modifiers: CTRL_SHIFT,
            vk: 0x78
        }
    );
}

#[test]
fn parses_alt_f10() {
    assert_eq!(
        parse_combo("Alt+F10").unwrap(),
        Combo {
            modifiers: MOD_ALT | MOD_NOREPEAT,
            vk: 0x79
        }
    );
}

#[test]
fn parses_ctrl_alt_letter() {
    assert_eq!(
        parse_combo("Ctrl+Alt+S").unwrap(),
        Combo {
            modifiers: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            vk: u32::from(b'S'),
        }
    );
}

#[test]
fn parses_digits_win_and_f24() {
    assert_eq!(
        parse_combo("Win+1").unwrap(),
        Combo {
            modifiers: MOD_WIN | MOD_NOREPEAT,
            vk: u32::from(b'1'),
        }
    );
    assert_eq!(parse_combo("Control+Alt+Shift+F24").unwrap().vk, 0x87);
    assert_eq!(parse_combo("Ctrl+F1").unwrap().vk, 0x70);
}

#[test]
fn is_case_insensitive_and_ignores_spaces() {
    let expected = parse_combo("Ctrl+Shift+F9").unwrap();
    assert_eq!(parse_combo("ctrl+shift+f9").unwrap(), expected);
    assert_eq!(parse_combo("CTRL+SHIFT+F9").unwrap(), expected);
    assert_eq!(parse_combo("  Ctrl + Shift +  f9 ").unwrap(), expected);
}

#[test]
fn rejects_invalid_combinations() {
    let invalid = [
        "",
        "   ",
        "F9",
        "Ctrl",
        "Ctrl+",
        "Ctrl++S",
        "Ctrl+Shift+",
        "Ctrl+Shift",
        "Ctrl+Shift+F9+F10",
        "Ctrl+X+S",
        "Ctrl+Ctrl+S",
        "Ctrl+Foo",
        "Ctrl+F0",
        "Ctrl+F25",
        "Ctrl+Space",
    ];
    for combo in invalid {
        assert!(parse_combo(combo).is_err(), "{combo:?} should be rejected");
    }
}

#[test]
fn parse_error_names_the_combo() {
    let err = parse_combo("Ctrl+Foo").unwrap_err();
    assert!(err.to_string().contains("Ctrl+Foo"), "{err}");
}

#[test]
fn debouncer_drops_events_inside_window() {
    let mut debounce = Debouncer::new(Duration::from_secs(1));
    let t0 = Instant::now();
    assert!(debounce.accept(t0));
    assert!(!debounce.accept(t0 + Duration::from_millis(500)));
    assert!(!debounce.accept(t0 + Duration::from_millis(999)));
    assert!(debounce.accept(t0 + Duration::from_millis(1000)));
    // The window restarts from the last accepted event, not the dropped one.
    assert!(!debounce.accept(t0 + Duration::from_millis(1500)));
    assert!(debounce.accept(t0 + Duration::from_millis(2000)));
}
