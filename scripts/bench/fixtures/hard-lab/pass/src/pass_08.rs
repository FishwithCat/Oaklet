use hard_ast::Node;

pub fn visit_08(node: &Node) -> u32 {
    node.id + 8
}

pub fn count_08(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_08(id: u32) -> Node {
    Node::new(id)
}
