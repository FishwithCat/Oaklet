#[derive(Clone, Debug)]
pub struct Node {
    pub weight: u32,
}

impl Node {
    pub fn new(weight: u32) -> Self {
        Self { weight }
    }

    pub fn weight(&self) -> u32 {
        self.weight
    }
}
