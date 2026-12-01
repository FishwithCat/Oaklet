use hard_ast::*;

pub fn emit_03(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_03(node: &Node) -> u32 {
    node.id
}

pub fn pair_03(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
