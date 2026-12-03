use crate::large::Ledger;

pub fn bump_00_0(ledger: &mut Ledger, delta: i64) -> i64 {
    ledger.add(delta);
    ledger.total()
}

pub fn bump_00_1(ledger: &mut Ledger, delta: i64) -> i64 {
    ledger.add(delta);
    ledger.total()
}

pub fn bump_00_2(ledger: &mut Ledger, delta: i64) -> i64 {
    ledger.add(delta);
    ledger.total()
}
