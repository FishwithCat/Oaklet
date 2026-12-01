pub struct Ticket {
    pub id: u32,
}

impl Ticket {
    pub fn new(id: u32) -> Self {
        Self { id }
    }
}

pub fn legacy_total(a: u32, b: u32) -> u32 {
    a + b
}

pub fn current_total(a: u32, b: u32) -> u32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds() {
        assert_eq!(legacy_total(2, 3), 5);
        assert_eq!(current_total(2, 3), 5);
    }
}
