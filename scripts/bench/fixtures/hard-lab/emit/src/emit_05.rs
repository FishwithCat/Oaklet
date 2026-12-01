use hard_ast::*;

pub fn emit_05(node: &Node) -> String {
    format!("{},", node.id)
}

pub fn id_05(node: &Node) -> u32 {
    node.id
}

pub fn pair_05(a: &Node, b: &Node) -> u32 {
    a.id + b.id
}
