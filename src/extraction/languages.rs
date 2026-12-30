//! Language-specific configurations for tree-sitter extraction.
//!
//! Rust is not here: it is read by rust-analyzer's parser (`super::rust`). Nor
//! are Emacs Lisp and Common Lisp, which have their own reader (`super::lisp`).

use tree_sitter::Language as TsLanguage;

use crate::types::{Language, NodeKind};

/// Language-specific configuration for extraction
pub struct LanguageConfig {
    /// Node types that map to functions
    pub function_types: &'static [&'static str],
    /// Node types that map to methods
    pub method_types: &'static [&'static str],
    /// Node types that map to classes
    pub class_types: &'static [&'static str],
    /// Node types that map to structs
    pub struct_types: &'static [&'static str],
    /// Node types that map to interfaces/traits
    pub interface_types: &'static [&'static str],
    /// Node types that map to enums
    pub enum_types: &'static [&'static str],
    /// Node types that map to imports
    pub import_types: &'static [&'static str],
    /// Node types that represent function calls
    pub call_types: &'static [&'static str],
    /// Node types that map to type aliases
    pub type_alias_types: &'static [&'static str],
    /// Node types that map to constants
    pub constant_types: &'static [&'static str],
    /// Node types that map to variables (reserved for future use)
    #[allow(dead_code)]
    pub variable_types: &'static [&'static str],
    /// Node types that map to modules/namespaces
    pub module_types: &'static [&'static str],
    /// Node types that represent a field/member access (e.g. `obj.field`)
    pub field_access_types: &'static [&'static str],
    /// tree-sitter field name holding the accessed member identifier
    /// (e.g. "field" in Rust, "property" in TS, "attribute" in Python).
    /// Empty string disables field-access extraction for the language.
    pub field_name_field: &'static str,
    /// Node types that represent an assignment; the left-hand side of one of
    /// these is treated as a field *write* (Mutates) rather than read.
    pub assignment_types: &'static [&'static str],
    /// Node types that represent a match/switch construct, used to detect
    /// scattered enum dispatch (control coupling).
    pub enum_match_types: &'static [&'static str],
    /// Node types that map to struct/class fields
    pub field_types: &'static [&'static str],
    /// Node types that map to enum variants/members
    pub enum_member_types: &'static [&'static str],
    /// Child node types of a type declaration that name supertypes it
    /// *extends* — base classes and superinterfaces. Searched recursively
    /// within the declaration (skipping its body), so wrappers like
    /// TypeScript's `class_heritage` need no special handling.
    pub extends_clause_types: &'static [&'static str],
    /// Child node types that name interfaces the type *implements*.
    ///
    /// Only languages that draw the distinction syntactically populate this;
    /// elsewhere everything is an `extends` edge, because the grammar gives
    /// no basis to say otherwise.
    pub implements_clause_types: &'static [&'static str],
}

/// Node kinds that name a type inside an inheritance clause.
///
/// Collection stops at the first match on any path, so a wrapper such as
/// Kotlin's `user_type` yields one name rather than also yielding the
/// `type_identifier` nested inside it.
pub const SUPERTYPE_NAME_TYPES: &[&str] = &[
    "type_identifier",
    "identifier",
    "constant",
    "user_type",
    "scoped_type_identifier",
    "qualified_type",
    "generic_type",
    "simple_identifier",
];

impl LanguageConfig {
    /// Convert a tree-sitter node type to our NodeKind
    pub fn node_type_to_kind(&self, node_type: &str) -> Option<NodeKind> {
        if self.function_types.contains(&node_type) {
            return Some(NodeKind::Function);
        }
        if self.method_types.contains(&node_type) {
            return Some(NodeKind::Method);
        }
        if self.class_types.contains(&node_type) {
            return Some(NodeKind::Class);
        }
        if self.struct_types.contains(&node_type) {
            return Some(NodeKind::Struct);
        }
        if self.interface_types.contains(&node_type) {
            return Some(NodeKind::Interface);
        }
        if self.enum_types.contains(&node_type) {
            return Some(NodeKind::Enum);
        }
        // Enum members before fields: some grammars reuse field-ish nodes.
        if self.enum_member_types.contains(&node_type) {
            return Some(NodeKind::EnumMember);
        }
        if self.field_types.contains(&node_type) {
            return Some(NodeKind::Field);
        }
        if self.import_types.contains(&node_type) {
            return Some(NodeKind::Import);
        }
        if self.type_alias_types.contains(&node_type) {
            return Some(NodeKind::TypeAlias);
        }
        if self.constant_types.contains(&node_type) {
            return Some(NodeKind::Constant);
        }
        if self.module_types.contains(&node_type) {
            return Some(NodeKind::Module);
        }
        None
    }

    /// Check if a node type represents a function call
    pub fn is_call_node(&self, node_type: &str) -> bool {
        self.call_types.contains(&node_type)
    }

    /// Check if a node type represents a field/member access
    pub fn is_field_access_node(&self, node_type: &str) -> bool {
        !self.field_name_field.is_empty() && self.field_access_types.contains(&node_type)
    }

    /// Check if a node type represents an assignment
    pub fn is_assignment_node(&self, node_type: &str) -> bool {
        self.assignment_types.contains(&node_type)
    }

    /// Check if a node type represents an import statement
    pub fn is_import_node(&self, node_type: &str) -> bool {
        self.import_types.contains(&node_type)
    }

    /// Check if a node type represents a match/switch construct
    pub fn is_enum_match_node(&self, node_type: &str) -> bool {
        self.enum_match_types.contains(&node_type)
    }
}

/// Get the tree-sitter language for a given Language
pub fn get_language(lang: Language) -> Option<TsLanguage> {
    match lang {
        Language::TypeScript | Language::Tsx => {
            Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
        }
        Language::JavaScript | Language::Jsx => Some(tree_sitter_javascript::LANGUAGE.into()),
        Language::Python => Some(tree_sitter_python::LANGUAGE.into()),
        Language::Go => Some(tree_sitter_go::LANGUAGE.into()),
        Language::Java => Some(tree_sitter_java::LANGUAGE.into()),
        Language::C => Some(tree_sitter_c::LANGUAGE.into()),
        Language::Cpp => Some(tree_sitter_cpp::LANGUAGE.into()),
        Language::CSharp => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        Language::Kotlin => Some(tree_sitter_kotlin_ng::LANGUAGE.into()),
        Language::Scala => Some(tree_sitter_scala::LANGUAGE.into()),
        Language::Groovy => Some(tree_sitter_groovy::LANGUAGE.into()),
        Language::Ruby => Some(tree_sitter_ruby::LANGUAGE.into()),
        Language::Bash => Some(tree_sitter_bash::LANGUAGE.into()),
        Language::Swift => Some(tree_sitter_swift::LANGUAGE.into()),
        _ => None,
    }
}

/// Whether symgraph can parse `lang`: with rust-analyzer's parser for Rust, its
/// own reader for the Lisps, else a tree-sitter grammar.
pub fn has_grammar(lang: Language) -> bool {
    matches!(
        lang,
        Language::Rust | Language::Elisp | Language::CommonLisp
    ) || get_language(lang).is_some()
}

/// Get the language configuration for a given Language
pub fn get_config(lang: Language) -> &'static LanguageConfig {
    match lang {
        Language::TypeScript | Language::Tsx => &TYPESCRIPT_CONFIG,
        Language::JavaScript | Language::Jsx => &JAVASCRIPT_CONFIG,
        Language::Python => &PYTHON_CONFIG,
        Language::Go => &GO_CONFIG,
        Language::Java => &JAVA_CONFIG,
        Language::C => &C_CONFIG,
        Language::Cpp => &CPP_CONFIG,
        Language::CSharp => &CSHARP_CONFIG,
        Language::Kotlin => &KOTLIN_CONFIG,
        Language::Scala => &SCALA_CONFIG,
        Language::Groovy => &GROOVY_CONFIG,
        Language::Ruby => &RUBY_CONFIG,
        Language::Bash => &BASH_CONFIG,
        Language::Swift => &SWIFT_CONFIG,
        _ => &DEFAULT_CONFIG,
    }
}

static DEFAULT_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &[],
    method_types: &[],
    class_types: &[],
    struct_types: &[],
    interface_types: &[],
    enum_types: &[],
    import_types: &[],
    call_types: &[],
    type_alias_types: &[],
    constant_types: &[],
    variable_types: &[],
    module_types: &[],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // no grammar, so nothing to read
    extends_clause_types: &[],
    implements_clause_types: &[],
};

static TYPESCRIPT_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &[
        "function_declaration",
        "arrow_function",
        "function_expression",
        "generator_function_declaration",
    ],
    method_types: &["method_definition", "method_signature"],
    class_types: &["class_declaration", "class"],
    struct_types: &[],
    interface_types: &["interface_declaration"],
    enum_types: &["enum_declaration"],
    import_types: &["import_statement", "import_clause"],
    call_types: &["call_expression", "new_expression"],
    type_alias_types: &["type_alias_declaration"],
    constant_types: &[],
    variable_types: &["variable_declaration", "lexical_declaration"],
    module_types: &["module", "namespace_declaration"],
    field_access_types: &["member_expression"],
    field_name_field: "property",
    assignment_types: &["assignment_expression", "augmented_assignment_expression"],
    enum_match_types: &["switch_statement"],
    field_types: &["public_field_definition", "property_signature"],
    enum_member_types: &["enum_assignment"],
    // Classes nest `extends_clause` inside `class_heritage`; interfaces
    // use `extends_type_clause` instead. The clause scan recurses, so the
    // wrapper needs no entry of its own.
    extends_clause_types: &["extends_clause", "extends_type_clause"],
    implements_clause_types: &["implements_clause"],
};

static JAVASCRIPT_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &[
        "function_declaration",
        "arrow_function",
        "function_expression",
        "generator_function_declaration",
    ],
    method_types: &["method_definition"],
    class_types: &["class_declaration", "class"],
    struct_types: &[],
    interface_types: &[],
    enum_types: &[],
    import_types: &["import_statement"],
    call_types: &["call_expression", "new_expression"],
    type_alias_types: &[],
    constant_types: &[],
    variable_types: &["variable_declaration", "lexical_declaration"],
    module_types: &[],
    field_access_types: &["member_expression"],
    field_name_field: "property",
    assignment_types: &["assignment_expression", "augmented_assignment_expression"],
    enum_match_types: &["switch_statement"],
    field_types: &[],
    enum_member_types: &[],
    // JS has no `extends_clause`: `class_heritage` holds the base name
    // directly. And no interfaces, so nothing ever implements.
    extends_clause_types: &["class_heritage"],
    implements_clause_types: &[],
};

static PYTHON_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_definition"],
    method_types: &[], // Python methods are function_definition inside class
    class_types: &["class_definition"],
    struct_types: &[],
    interface_types: &[],
    enum_types: &[],
    import_types: &["import_statement", "import_from_statement"],
    call_types: &["call"],
    type_alias_types: &[],
    constant_types: &[],
    variable_types: &["assignment"],
    module_types: &[],
    field_access_types: &["attribute"],
    field_name_field: "attribute",
    assignment_types: &["assignment", "augmented_assignment"],
    enum_match_types: &["match_statement"],
    field_types: &[],
    enum_member_types: &[],
    // The bases live in an `argument_list` under the `superclasses`
    // field — matched on node kind, which is why it is not "superclasses".
    // Safe because only a declaration's non-body children are scanned.
    extends_clause_types: &["argument_list"],
    implements_clause_types: &[],
};

static GO_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_declaration"],
    method_types: &["method_declaration"],
    class_types: &[],
    struct_types: &["type_declaration"], // Go structs are type declarations
    interface_types: &["type_declaration"], // Go interfaces too
    enum_types: &[],
    import_types: &["import_declaration", "import_spec"],
    call_types: &["call_expression"],
    type_alias_types: &["type_alias"],
    constant_types: &["const_declaration"],
    variable_types: &["var_declaration", "short_var_declaration"],
    module_types: &["package_clause"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // implicit interface satisfaction
    extends_clause_types: &[],
    implements_clause_types: &[],
};

static JAVA_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &[],
    method_types: &["method_declaration", "constructor_declaration"],
    class_types: &["class_declaration"],
    struct_types: &[],
    interface_types: &["interface_declaration"],
    enum_types: &["enum_declaration"],
    import_types: &["import_declaration"],
    call_types: &["method_invocation", "object_creation_expression"],
    type_alias_types: &[],
    constant_types: &["field_declaration"],
    variable_types: &["local_variable_declaration"],
    module_types: &["package_declaration"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    extends_clause_types: &["superclass", "extends_interfaces"],
    implements_clause_types: &["super_interfaces"],
};

static C_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_definition"],
    method_types: &[],
    class_types: &[],
    struct_types: &["struct_specifier"],
    interface_types: &[],
    enum_types: &["enum_specifier"],
    import_types: &["preproc_include"],
    call_types: &["call_expression"],
    type_alias_types: &["type_definition"],
    constant_types: &["preproc_def"],
    variable_types: &["declaration"],
    module_types: &[],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // C has no inheritance
    extends_clause_types: &[],
    implements_clause_types: &[],
};

static CPP_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_definition"],
    method_types: &["function_definition"], // Methods are function_definition inside class
    class_types: &["class_specifier"],
    struct_types: &["struct_specifier"],
    interface_types: &[],
    enum_types: &["enum_specifier"],
    import_types: &["preproc_include"],
    call_types: &["call_expression"],
    type_alias_types: &["type_definition", "alias_declaration"],
    constant_types: &["preproc_def"],
    variable_types: &["declaration"],
    module_types: &["namespace_definition"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // access specifiers are skipped by the name filter
    extends_clause_types: &["base_class_clause"],
    implements_clause_types: &[],
};

static CSHARP_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &[],
    method_types: &[
        "method_declaration",
        "constructor_declaration",
        "destructor_declaration",
        "operator_declaration",
        "conversion_operator_declaration",
    ],
    class_types: &["class_declaration", "record_declaration"],
    struct_types: &["struct_declaration"],
    interface_types: &["interface_declaration"],
    enum_types: &["enum_declaration"],
    import_types: &["using_directive"],
    call_types: &["invocation_expression", "object_creation_expression"],
    type_alias_types: &["delegate_declaration"],
    constant_types: &["field_declaration"], // C# constants are field_declaration with const modifier
    variable_types: &["variable_declaration"],
    module_types: &["namespace_declaration"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // C# does not separate the base class from interfaces syntactically
    extends_clause_types: &["base_list"],
    implements_clause_types: &[],
};

static KOTLIN_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_declaration", "anonymous_function"],
    method_types: &["function_declaration"], // Methods are function_declaration inside class
    class_types: &["class_declaration", "object_declaration"],
    struct_types: &[],
    interface_types: &["class_declaration"], // Interfaces use class_declaration with interface modifier
    enum_types: &["class_declaration"],      // Enums use class_declaration with enum modifier
    import_types: &["import"],
    call_types: &["call_expression", "constructor_invocation"],
    type_alias_types: &["type_alias"],
    constant_types: &["property_declaration"],
    variable_types: &["property_declaration"],
    module_types: &["package_header", "companion_object"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // constructor_invocation unwraps to user_type
    extends_clause_types: &["delegation_specifiers"],
    implements_clause_types: &[],
};

static SCALA_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_definition", "function_declaration"],
    method_types: &["function_definition", "function_declaration"],
    class_types: &["class_definition", "object_definition"],
    struct_types: &[],
    interface_types: &["trait_definition"],
    enum_types: &["enum_definition"],
    import_types: &["import_declaration"],
    call_types: &["call_expression"],
    type_alias_types: &["type_definition"],
    constant_types: &["val_definition", "val_declaration"],
    variable_types: &["var_definition", "var_declaration"],
    module_types: &["package_clause", "package_object"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // covers both extends and with
    extends_clause_types: &["extends_clause"],
    implements_clause_types: &[],
};

static RUBY_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["method", "singleton_method"],
    method_types: &["method", "singleton_method"],
    class_types: &["class"],
    struct_types: &[],
    interface_types: &["module"],
    enum_types: &[],
    import_types: &["call"], // require/require_relative are call expressions
    call_types: &["call", "method_call"],
    type_alias_types: &[],
    constant_types: &["assignment"], // ALLCAPS = ... — best-effort
    variable_types: &["assignment"],
    module_types: &["module"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    extends_clause_types: &["superclass"],
    implements_clause_types: &[],
};

/// Shell scripts have functions and commands, nothing else worth a node. A
/// call is any command: one naming a function in the project resolves to
/// it, and the rest (`ls`, `grep`, builtins) resolve to nothing and drop out.
static BASH_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_definition"],
    method_types: &[],
    class_types: &[],
    struct_types: &[],
    interface_types: &[],
    enum_types: &[],
    import_types: &[],
    call_types: &["command"],
    type_alias_types: &[],
    constant_types: &[],
    variable_types: &[],
    module_types: &[],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    extends_clause_types: &[],
    implements_clause_types: &[],
};

/// tree-sitter-swift reads `struct`, `class`, `enum`, `actor` and
/// `extension` all as `class_declaration`; the extractor tells them apart by
/// its `declaration_kind` (`swift_kind`). An extension is a class node named
/// after the type it extends, so its members qualify as `Point::area`.
///
/// Properties are left out: a local `let x = f()` is a `property_declaration`
/// too, and as a node it would become the caller of `f`.
static SWIFT_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_declaration"],
    method_types: &[
        "init_declaration",
        "deinit_declaration",
        "subscript_declaration",
        "protocol_function_declaration",
    ],
    class_types: &["class_declaration"],
    struct_types: &[],
    interface_types: &["protocol_declaration"],
    enum_types: &[],
    import_types: &["import_declaration"],
    // `Point(x: 1)` is a call_expression; `Array<Int>()` a constructor.
    call_types: &["call_expression", "constructor_expression"],
    type_alias_types: &["typealias_declaration"],
    constant_types: &[],
    variable_types: &[],
    module_types: &[],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // superclass and protocols alike: `class C: Base, Shape`
    extends_clause_types: &["inheritance_specifier"],
    implements_clause_types: &[],
};

static GROOVY_CONFIG: LanguageConfig = LanguageConfig {
    function_types: &["function_definition"],
    method_types: &["method_declaration", "constructor_declaration"],
    class_types: &["class_declaration"],
    struct_types: &[],
    interface_types: &["interface_declaration"],
    enum_types: &["enum_declaration"],
    import_types: &["import_declaration"],
    call_types: &[
        "method_invocation",
        "juxt_function_call",
        "object_creation_expression",
    ],
    type_alias_types: &[],
    constant_types: &["constant_declaration", "field_declaration"],
    variable_types: &["local_variable_declaration"],
    module_types: &["package_declaration"],
    field_access_types: &[],
    field_name_field: "",
    assignment_types: &[],
    enum_match_types: &[],
    field_types: &[],
    enum_member_types: &[],
    // same shape as Java
    extends_clause_types: &["superclass", "extends_interfaces"],
    implements_clause_types: &["super_interfaces"],
};
