macro_rules! accessor {
    ($name:ident) => {
        pub fn $name(&self) -> u32 {
            self.value
        }
    };
}

pub struct Counter {
    pub value: u32,
}

impl Counter {
    accessor!(get_value);

    pub fn read(&self) -> u32 {
        self.get_value()
    }
}
