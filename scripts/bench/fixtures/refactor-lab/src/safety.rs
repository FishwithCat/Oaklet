pub struct Limits {
    pub value: u32,
    pub len: u32,
}

impl Limits {
    pub fn new(value: u32, len: u32) -> Self {
        Self { value, len }
    }

    pub fn sum(&self) -> u32 {
        self.value + self.len
    }
}
