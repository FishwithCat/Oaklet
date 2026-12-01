use hard_ast::Node;

pub fn visit_09(node: &Node) -> u32 {
    node.id + 9
}

pub fn count_09(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_09(id: u32) -> Node {
    Node::new(id)
}
