use hard_ast::Node;

pub fn visit_07(node: &Node) -> u32 {
    node.id + 7
}

pub fn count_07(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_07(id: u32) -> Node {
    Node::new(id)
}
