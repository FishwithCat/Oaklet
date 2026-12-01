use hard_ast::Node;

pub fn visit_00(node: &Node) -> u32 {
    node.id + 0
}

pub fn count_00(nodes: &[Node]) -> usize {
    nodes.len()
}

pub fn make_00(id: u32) -> Node {
    Node::new(id)
}
