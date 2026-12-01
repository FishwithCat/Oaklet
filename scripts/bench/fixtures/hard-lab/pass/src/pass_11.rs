use hard_ast::Node;

pub fn visit_11(node: &Node) -> u32 {
    node.id + 11
}

pub fn count_11(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_11(id: u32) -> Node {
    Node::new(id)
}
