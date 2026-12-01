use hard_ast::Node as AstNode;

pub fn check_00(node: &AstNode) -> bool {
    node.id > 0
}

pub fn same_00(a: &AstNode, b: &AstNode) -> bool {
    a.id == b.id
}
