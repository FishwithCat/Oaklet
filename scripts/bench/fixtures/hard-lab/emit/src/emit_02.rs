use hard_ast::*;

pub fn emit_02(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_02(node: &Node) -> u32 {
    node.id
}

pub fn pair_02(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
