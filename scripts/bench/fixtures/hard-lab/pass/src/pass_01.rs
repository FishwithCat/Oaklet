use hard_ast::Node;

pub fn visit_01(node: &Node) -> u32 {
    node.id + 1
}

pub fn count_01(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_01(id: u32) -> Node {
    Node::new(id)
}
