//! The grammars of Ibexx's code map, in a file of their own. They are most of
//! the program's size, and on Windows a program's whole file is read at every
//! start: kept apart, they are read only when the map is used.

/// Which revision of this list the program and the file were built for. A
/// file from another build is refused rather than read wrong.
#[no_mangle]
pub extern "C" fn ibexx_grammars_revision() -> u32 {
    1
}

/// The grammar for a language, by its place in Ibexx's list of languages,
/// as tree-sitter's own pointer. Null for a place past the end.
#[no_mangle]
pub extern "C" fn ibexx_grammar(which: u32) -> *const () {
    let grammar = match which {
        0 => tree_sitter_rust::LANGUAGE,
        1 => tree_sitter_python::LANGUAGE,
        2 => tree_sitter_javascript::LANGUAGE,
        3 => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        4 => tree_sitter_typescript::LANGUAGE_TSX,
        5 => tree_sitter_go::LANGUAGE,
        6 => tree_sitter_java::LANGUAGE,
        7 => tree_sitter_c::LANGUAGE,
        8 => tree_sitter_cpp::LANGUAGE,
        9 => tree_sitter_c_sharp::LANGUAGE,
        10 => tree_sitter_ruby::LANGUAGE,
        11 => tree_sitter_php::LANGUAGE_PHP,
        _ => return std::ptr::null(),
    };
    // SAFETY: each grammar's function only hands back its static table
    unsafe { grammar.into_raw()() }
}
