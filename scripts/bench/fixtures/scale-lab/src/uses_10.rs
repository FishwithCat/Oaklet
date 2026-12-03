use crate::large::Ledger;

pub fn bump_10_0(ledger: &mut Ledger, delta: i64) -> i64 {
    ledger.add(delta);
    ledger.total()
}

pub fn bump_10_1(ledger: &mut Ledger, delta: i64) -> i64 {
    ledger.add(delta);
    ledger.total()
}

pub fn bump_10_2(ledger: &mut Ledger, delta: i64) -> i64 {
    ledger.add(delta);
    ledger.total()
}
