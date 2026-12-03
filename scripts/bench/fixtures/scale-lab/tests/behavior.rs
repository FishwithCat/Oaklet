use scale_lab::{ledger_total, make_ledger, other_total};

#[test]
fn totals_every_entry() {
    let ledger = make_ledger();
    assert_eq!(ledger_total(&ledger), 42);
}

#[test]
fn keeps_the_unrelated_ledger_apart() {
    assert_eq!(other_total(), 7);
}
