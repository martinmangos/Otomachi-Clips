use super::*;

fn id(low: u32) -> AdapterId {
    AdapterId { high: 0, low }
}

fn setup(native: Role, supervised: bool) -> Setup {
    Setup {
        native,
        start: native,
        supervised,
        blocked: false,
        automatic: true,
        counters: Adapters {
            high_performance: "0x0000fc35".into(),
            power_saving: "0x0000f80a".into(),
        },
        cards: Cards {
            power_saving: id(1),
            high_performance: id(2),
            power_saving_name: "Integrated".into(),
            high_performance_name: "Dedicated".into(),
        },
    }
}

#[test]
fn a_process_on_the_fast_gpu_reaches_the_other_by_itself() {
    let on_fast = setup(Role::HighPerformance, false);
    assert_eq!(
        on_fast.reach(Role::HighPerformance, false),
        Reach::InProcess
    );
    assert_eq!(on_fast.reach(Role::PowerSaving, false), Reach::InProcess);
    // Unless the other GPU already showed nothing.
    assert_eq!(on_fast.reach(Role::PowerSaving, true), Reach::No);
}

#[test]
fn a_process_on_the_integrated_gpu_needs_the_other_build_for_the_fast_one() {
    let on_integrated = setup(Role::PowerSaving, true);
    assert_eq!(
        on_integrated.reach(Role::PowerSaving, false),
        Reach::InProcess
    );
    assert_eq!(
        on_integrated.reach(Role::HighPerformance, false),
        Reach::Handover
    );
    // With nobody to start it, it cannot.
    assert_eq!(
        setup(Role::PowerSaving, false).reach(Role::HighPerformance, false),
        Reach::No
    );
    // And not once that build has failed.
    let blocked = Setup {
        blocked: true,
        ..on_integrated
    };
    assert_eq!(blocked.reach(Role::HighPerformance, false), Reach::No);
}

#[test]
fn recording_on_the_native_gpu_names_no_adapter() {
    let on_fast = setup(Role::HighPerformance, false);
    assert_eq!(on_fast.adapter_for(Role::HighPerformance), None);
    assert_eq!(on_fast.adapter_for(Role::PowerSaving), Some(id(1)));
    let on_integrated = setup(Role::PowerSaving, true);
    assert_eq!(on_integrated.adapter_for(Role::PowerSaving), None);
}

#[test]
fn cards_are_told_apart_by_their_ids() {
    let cards = setup(Role::HighPerformance, false).cards;
    assert_eq!(cards.role_of(id(1)), Some(Role::PowerSaving));
    assert_eq!(cards.role_of(id(2)), Some(Role::HighPerformance));
    assert_eq!(cards.role_of(id(3)), None);
    assert_eq!(cards.name(Role::PowerSaving), "Integrated");
}
