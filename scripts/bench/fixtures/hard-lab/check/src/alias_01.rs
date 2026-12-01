use hard_ast::Node as AstNode;

pub fn check_01(node: &AstNode) -> bool {
    node.id > 1
}

pub fn same_01(a: &AstNode, b: &AstNode) -> bool {
    a.id == b.id
}
