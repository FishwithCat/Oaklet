#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: u32,
}

impl Node {
    pub fn new(id: u32) -> Self {
        Self { id }
    }
}

pub fn walk(node: &Node, visit: &mut impl FnMut(&Node)) {
    visit(node);
}
