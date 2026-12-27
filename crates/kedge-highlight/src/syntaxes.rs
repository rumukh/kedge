//! What's special about each language that [`crate::code`] knows.

use crate::{
    Kind::{Constant, Keyword, Property, Type, Variable},
    code::{BACKTICK, DOUBLE, PLAIN, Quote, SINGLE, Syntax, TRIPLE},
};

const SLASHES: Syntax = Syntax {
    line_comments: &["//"],
    comment: Some(("/*", "*/")),
    strings: &[DOUBLE, SINGLE],
    ..PLAIN
};

pub(crate) static RUST: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "as async await break const continue crate dyn else enum extern fn for gen if impl in let \
             loop macro_rules match mod move mut pub ref return static struct super trait type \
             unsafe use where while yield",
        ),
        (
            Type,
            "bool char f16 f32 f64 f128 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize",
        ),
        (Constant, "true false"),
        (Variable, "self"),
    ],
    has_nested_comments: true,
    strings: &[Quote {
        has_lines: true,
        ..DOUBLE
    }],
    prefixes: &["b", "c"],
    is_rust: true,
    has_macros: true,
    ..SLASHES
};

pub(crate) static C: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "alignas alignof auto break case const constexpr continue default do else enum extern for \
             goto if inline register restrict return sizeof static static_assert struct switch \
             thread_local typedef typeof union volatile while _Atomic _Generic _Noreturn",
        ),
        (
            Type,
            "bool char double float int int8_t int16_t int32_t int64_t intptr_t long ptrdiff_t short \
             signed size_t ssize_t uint8_t uint16_t uint32_t uint64_t uintptr_t unsigned void \
             wchar_t",
        ),
        (Constant, "true false NULL nullptr"),
    ],
    has_directives: true,
    has_arrows: true,
    prefixes: &["L", "u", "U", "u8"],
    ..SLASHES
};

pub(crate) static CPP: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "alignas alignof and asm auto break case catch class co_await co_return co_yield concept \
             const const_cast consteval constexpr constinit continue decltype default delete do \
             dynamic_cast else enum explicit export extern final for friend goto if import inline \
             module mutable namespace new noexcept not operator or override private protected public \
             register reinterpret_cast requires return sizeof static static_assert static_cast \
             struct switch template thread_local throw try typedef typeid typename union using \
             virtual volatile while xor",
        ),
        (
            Type,
            "bool char char8_t char16_t char32_t double float int int8_t int16_t int32_t int64_t \
             intptr_t long ptrdiff_t short signed size_t ssize_t string string_view uint8_t uint16_t \
             uint32_t uint64_t uintptr_t unsigned void wchar_t",
        ),
        (Constant, "true false NULL nullptr"),
        (Variable, "this"),
    ],
    has_directives: true,
    has_arrows: true,
    has_raw_strings: true,
    prefixes: &["L", "u", "U", "u8"],
    ..SLASHES
};

pub(crate) static C_SHARP: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract add alias and as async await base break case catch checked class const continue \
             default delegate do else enum event explicit extern file finally fixed for foreach from \
             get global goto group if implicit in init interface internal into is join let lock \
             managed namespace new not on operator or orderby out override params partial private \
             protected public readonly record ref remove required return scoped sealed select set \
             sizeof stackalloc static struct switch throw try typeof unchecked unsafe using virtual \
             volatile when where while with yield",
        ),
        (
            Type,
            "bool byte char decimal double dynamic float int long nint nuint object sbyte short \
             string uint ulong ushort var void",
        ),
        (Constant, "true false null"),
        (Variable, "this value"),
    ],
    has_directives: true,
    strings: &[
        Quote {
            open: "$@\"",
            escape: None,
            has_lines: true,
            doubles: true,
            insert: "{",
            ..DOUBLE
        },
        Quote {
            open: "$\"\"\"",
            escape: None,
            insert: "{",
            ..TRIPLE
        },
        Quote {
            open: "$\"",
            insert: "{",
            ..DOUBLE
        },
        Quote {
            open: "@\"",
            escape: None,
            has_lines: true,
            doubles: true,
            ..DOUBLE
        },
        Quote {
            escape: None,
            ..TRIPLE
        },
        DOUBLE,
        SINGLE,
    ],
    ..SLASHES
};

pub(crate) static JAVA: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract assert break case catch class const continue default do else enum exports \
             extends final finally for goto if implements import instanceof interface module native \
             new non-sealed package permits private protected public record requires return sealed \
             static strictfp switch synchronized throw throws transient try volatile when while with \
             yield",
        ),
        (
            Type,
            "boolean byte char double float int long short var void",
        ),
        (Constant, "true false null"),
        (Variable, "this super"),
    ],
    has_decorators: true,
    strings: &[TRIPLE, DOUBLE, SINGLE],
    ..SLASHES
};

pub(crate) static GROOVY: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract as assert break case catch class continue def default do else enum extends final \
             finally for if implements import in instanceof interface new package private protected \
             public return static switch throw throws trait try while",
        ),
        (Type, "boolean byte char double float int long short void"),
        (Constant, "true false null"),
        (Variable, "this super it"),
    ],
    has_decorators: true,
    strings: &[
        Quote {
            insert: "${",
            ..TRIPLE
        },
        Quote {
            open: "'''",
            close: "'''",
            ..TRIPLE
        },
        Quote {
            insert: "${",
            ..DOUBLE
        },
        SINGLE,
    ],
    has_keys: true,
    ..SLASHES
};

pub(crate) static KOTLIN: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract actual annotation as break by catch class companion const constructor continue \
             crossinline data do else enum expect external final finally for fun get if import in \
             infix init inline inner interface internal is lateinit noinline object open operator out \
             override package private protected public reified return sealed set suspend tailrec \
             throw try typealias val value var vararg when where while",
        ),
        (Constant, "true false null"),
        (Variable, "this super it"),
    ],
    has_nested_comments: true,
    has_decorators: true,
    strings: &[
        Quote {
            escape: None,
            insert: "${",
            ..TRIPLE
        },
        Quote {
            insert: "${",
            ..DOUBLE
        },
        SINGLE,
    ],
    ..SLASHES
};

pub(crate) static SWIFT: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "actor any as associatedtype async await borrowing break case catch class consuming \
             continue default defer deinit do else enum extension fallthrough fileprivate final for \
             func get guard if import in indirect infix init inout internal is isolated lazy let \
             mutating nonisolated nonmutating open operator optional override package postfix \
             precedencegroup prefix private protocol public repeat required rethrows return set some \
             static struct subscript switch throw throws try typealias unowned var weak where while",
        ),
        (Constant, "true false nil"),
        (Variable, "self super Self"),
    ],
    has_nested_comments: true,
    has_decorators: true,
    has_directives: true,
    strings: &[
        Quote {
            insert: "\\(",
            ..TRIPLE
        },
        Quote {
            insert: "\\(",
            ..DOUBLE
        },
    ],
    ..SLASHES
};

pub(crate) static GO: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "break case chan const continue default defer else fallthrough for func go goto if import \
             interface map package range return select struct switch type var",
        ),
        (
            Type,
            "any bool byte comparable complex64 complex128 error float32 float64 int int8 int16 int32 \
             int64 rune string uint uint8 uint16 uint32 uint64 uintptr",
        ),
        (Constant, "true false nil iota"),
    ],
    strings: &[
        Quote {
            escape: None,
            ..BACKTICK
        },
        DOUBLE,
        SINGLE,
    ],
    ..SLASHES
};

const JAVA_SCRIPT_WORDS: &str = "as async await break case catch class const continue debugger default delete do else export \
     extends finally for from function get if import in instanceof let new of return set static \
     switch throw try typeof using var void while with yield";

const JAVA_SCRIPT_STRINGS: &[Quote] = &[
    DOUBLE,
    SINGLE,
    Quote {
        insert: "${",
        ..BACKTICK
    },
];

pub(crate) static JAVA_SCRIPT: Syntax = Syntax {
    words: &[
        (Keyword, JAVA_SCRIPT_WORDS),
        (Constant, "true false null undefined NaN Infinity"),
        (Variable, "this super arguments"),
    ],
    strings: JAVA_SCRIPT_STRINGS,
    has_regexes: true,
    has_tags: true,
    has_decorators: true,
    has_keys: true,
    ..SLASHES
};

pub(crate) static TYPE_SCRIPT: Syntax = Syntax {
    words: &[
        (Keyword, JAVA_SCRIPT_WORDS),
        (
            Keyword,
            "abstract accessor asserts declare enum implements infer interface is keyof module \
             namespace out override private protected public readonly require satisfies type unique",
        ),
        (
            Type,
            "any bigint boolean never number object string symbol unknown",
        ),
        (Constant, "true false null undefined NaN Infinity"),
        (Variable, "this super arguments"),
    ],
    strings: JAVA_SCRIPT_STRINGS,
    has_regexes: true,
    has_tags: true,
    has_decorators: true,
    has_keys: true,
    ..SLASHES
};

pub(crate) static DART: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract as assert async await base break case catch class const continue covariant \
             default deferred do else enum export extends extension external factory final finally \
             for get hide if implements import in interface is late library mixin new of on operator \
             part required rethrow return sealed set show static switch sync throw try typedef var \
             when while with yield",
        ),
        (Type, "bool double dynamic int num void"),
        (Constant, "true false null"),
        (Variable, "this super"),
    ],
    strings: &[
        Quote {
            insert: "${",
            ..TRIPLE
        },
        Quote {
            open: "'''",
            close: "'''",
            insert: "${",
            ..TRIPLE
        },
        Quote {
            insert: "${",
            ..DOUBLE
        },
        Quote {
            insert: "${",
            ..SINGLE
        },
    ],
    prefixes: &["r"],
    has_decorators: true,
    has_keys: true,
    ..SLASHES
};

pub(crate) static SCALA: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract as case catch class def derives do else end enum export extends extension final \
             finally for given if implicit import inline lazy match new object opaque open override \
             package private protected return sealed then throw trait transparent try type using val \
             var while with yield",
        ),
        (Constant, "true false null"),
        (Variable, "this super"),
    ],
    has_nested_comments: true,
    has_decorators: true,
    strings: &[
        Quote {
            escape: None,
            insert: "${",
            ..TRIPLE
        },
        Quote {
            insert: "${",
            ..DOUBLE
        },
        SINGLE,
    ],
    prefixes: &["s", "f", "raw"],
    ..SLASHES
};

pub(crate) static ZIG: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "addrspace align allowzero and anyframe asm async await break callconv catch comptime \
             const continue defer else enum errdefer error export extern fn for if inline linksection \
             noalias noinline nosuspend opaque or orelse packed pub resume return struct suspend \
             switch test threadlocal try union unreachable usingnamespace var volatile while",
        ),
        (
            Type,
            "anyerror anyopaque anytype bool comptime_float comptime_int f16 f32 f64 f80 f128 i8 i16 \
             i32 i64 i128 isize noreturn type u8 u16 u32 u64 u128 usize void",
        ),
        (Constant, "true false null undefined"),
    ],
    comment: None,
    has_decorators: true,
    ..SLASHES
};

pub(crate) static SOLIDITY: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract anonymous as assembly break calldata case catch constant constructor continue \
             contract default delete do else emit enum error event external fallback for function if \
             immutable import indexed interface internal is let library mapping memory modifier new \
             override payable pragma private public pure receive return returns revert storage struct \
             switch try type unchecked using view virtual while",
        ),
        (
            Type,
            "address bool bytes bytes4 bytes32 int int256 string uint uint8 uint16 uint32 uint64 \
             uint128 uint256",
        ),
        (Constant, "true false ether gwei wei"),
        (Variable, "this msg block tx super"),
    ],
    ..SLASHES
};

pub(crate) static SHADER: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "attribute break buffer case cbuffer centroid const continue continuing default discard \
             do else enable flat fn for highp if in inout invariant layout let loop lowp mediump \
             noperspective out override packoffset precision readonly register return sample shared \
             smooth static struct switch uniform var varying void while workgroup writeonly",
        ),
        (
            Type,
            "array atomic bool f16 f32 float float2 float3 float4 float4x4 half i32 int mat2 mat2x2 \
             mat3 mat3x3 mat4 mat4x4 sampler sampler2D texture_2d u32 uint uvec2 uvec3 uvec4 vec2 \
             vec2f vec3 vec3f vec4 vec4f",
        ),
        (Constant, "true false"),
    ],
    has_directives: true,
    has_decorators: true,
    ..SLASHES
};

pub(crate) static PROTOBUF: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "edition enum extend extensions import map message oneof option optional package public \
             repeated required reserved returns rpc service stream syntax to weak",
        ),
        (
            Type,
            "bool bytes double fixed32 fixed64 float int32 int64 sfixed32 sfixed64 sint32 sint64 \
             string uint32 uint64",
        ),
        (Constant, "true false"),
    ],
    ..SLASHES
};

pub(crate) static JSON: Syntax = Syntax {
    words: &[(Constant, "true false null NaN Infinity undefined")],
    has_keys: true,
    has_quoted_keys: true,
    ..SLASHES
};

pub(crate) static PHP: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract and as break callable case catch class clone const continue declare default do \
             echo else elseif empty enddeclare endfor endforeach endif endswitch endwhile enum eval \
             exit extends final finally fn for foreach function global goto if implements include \
             include_once instanceof insteadof interface isset list match namespace new or print \
             private protected public readonly require require_once return static switch throw trait \
             try unset use var while xor yield",
        ),
        (
            Type,
            "array bool float int iterable mixed never object string void",
        ),
        (Constant, "true false null TRUE FALSE NULL"),
        (Variable, "self parent"),
    ],
    line_comments: &["//", "# "],
    strings: &[
        Quote {
            has_lines: true,
            insert: "{$",
            ..DOUBLE
        },
        Quote {
            has_lines: true,
            ..SINGLE
        },
        BACKTICK,
    ],
    variables: b"$",
    has_heredocs: true,
    has_arrows: true,
    ..SLASHES
};

const HASHES: Syntax = Syntax {
    line_comments: &["#"],
    strings: &[DOUBLE, SINGLE],
    ..PLAIN
};

const TRIPLE_SINGLE: Quote = Quote {
    open: "'''",
    close: "'''",
    ..TRIPLE
};

pub(crate) static PYTHON: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "and as assert async await break case class continue def del elif else except finally for \
             from global if import in is lambda match nonlocal not or pass raise return try type \
             while with yield",
        ),
        (
            Type,
            "bool bytes complex dict float frozenset int list object set str tuple",
        ),
        (Constant, "True False None Ellipsis NotImplemented"),
        (Variable, "self cls"),
    ],
    strings: &[
        Quote {
            open: "f\"\"\"",
            insert: "{",
            ..TRIPLE
        },
        Quote {
            open: "f'''",
            insert: "{",
            ..TRIPLE_SINGLE
        },
        Quote {
            open: "f\"",
            insert: "{",
            ..DOUBLE
        },
        Quote {
            open: "f'",
            insert: "{",
            ..SINGLE
        },
        TRIPLE,
        TRIPLE_SINGLE,
        DOUBLE,
        SINGLE,
    ],
    prefixes: &[
        "r", "b", "u", "R", "B", "U", "F", "rb", "br", "Rb", "bR", "rf", "fr", "Rf", "fR",
    ],
    has_decorators: true,
    ..HASHES
};

const RUBY_STRINGS: &[Quote] = &[
    Quote {
        has_lines: true,
        insert: "#{",
        ..DOUBLE
    },
    Quote {
        has_lines: true,
        ..SINGLE
    },
    Quote {
        insert: "#{",
        ..BACKTICK
    },
];

pub(crate) static RUBY: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "alias and attr_accessor attr_reader attr_writer begin break case class def defined do \
             else elsif end ensure extend for if in include loop module next not or prepend private \
             protected public raise redo require require_relative rescue retry return super then \
             undef unless until when while yield",
        ),
        (Constant, "true false nil"),
        (Variable, "self"),
    ],
    strings: RUBY_STRINGS,
    variables: b"$@",
    has_symbols: true,
    has_heredocs: true,
    has_regexes: true,
    has_marked_names: true,
    has_keys: true,
    ..HASHES
};

pub(crate) static ELIXIR: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "after alias and case catch cond def defdelegate defexception defguard defimpl defmacro \
             defmacrop defmodule defp defprotocol defstruct do else end fn for if import in not or \
             quote raise receive require rescue super try unless unquote use when with",
        ),
        (Constant, "true false nil"),
    ],
    strings: &[
        Quote {
            insert: "#{",
            ..TRIPLE
        },
        Quote {
            has_lines: true,
            insert: "#{",
            ..DOUBLE
        },
        SINGLE,
    ],
    has_decorators: true,
    has_symbols: true,
    has_marked_names: true,
    has_keys: true,
    ..HASHES
};

pub(crate) static PERL: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "and bless catch cmp continue delete die do each else elsif eq eval exists for foreach ge \
             given gt if keys last le local lt my ne next no not or our package print push redo ref \
             require return say scalar shift sub undef unless until use values wantarray warn when \
             while xor",
        ),
        (Variable, "self"),
    ],
    strings: &[
        Quote {
            has_lines: true,
            ..DOUBLE
        },
        Quote {
            has_lines: true,
            ..SINGLE
        },
        BACKTICK,
    ],
    variables: b"$@",
    has_heredocs: true,
    has_regexes: true,
    has_arrows: true,
    ..HASHES
};

pub(crate) static R: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "break else for function if in library next repeat require return while",
        ),
        (
            Constant,
            "TRUE FALSE NULL NA NaN Inf T F NA_integer_ NA_character_",
        ),
    ],
    ..HASHES
};

pub(crate) static JULIA: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "abstract baremodule begin break catch const continue do else elseif end export finally \
             for function global if import in isa let local macro module mutable primitive public \
             quote return struct try type using where while",
        ),
        (Constant, "true false nothing missing NaN Inf"),
    ],
    comment: Some(("#=", "=#")),
    has_nested_comments: true,
    strings: &[
        Quote {
            insert: "$(",
            ..TRIPLE
        },
        Quote {
            insert: "$(",
            ..DOUBLE
        },
    ],
    prefixes: &["r", "raw", "b"],
    has_decorators: true,
    has_symbols: true,
    has_marked_names: true,
    ..HASHES
};

pub(crate) static NIX: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "assert else if import in inherit let or rec then with",
        ),
        (Constant, "true false null"),
        (Variable, "builtins"),
    ],
    comment: Some(("/*", "*/")),
    strings: &[
        Quote {
            open: "''",
            close: "''",
            escape: None,
            insert: "${",
            ..TRIPLE
        },
        Quote {
            has_lines: true,
            insert: "${",
            ..DOUBLE
        },
    ],
    ..HASHES
};

pub(crate) static HCL: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "data dynamic else endfor endif for for_each if in locals module moved output provider \
             resource terraform variable",
        ),
        (Type, "any bool list map number object set string tuple"),
        (Constant, "true false null"),
        (Variable, "var local each self path"),
    ],
    line_comments: &["#", "//"],
    comment: Some(("/*", "*/")),
    strings: &[Quote {
        insert: "${",
        ..DOUBLE
    }],
    has_heredocs: true,
    ..HASHES
};

pub(crate) static GRAPH_QL: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "directive enum extend fragment implements input interface mutation on query repeatable \
             scalar schema subscription type union",
        ),
        (Constant, "true false null"),
    ],
    strings: &[TRIPLE, DOUBLE],
    variables: b"$",
    has_decorators: true,
    has_keys: true,
    ..HASHES
};

pub(crate) static CMAKE: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "and break continue defined else elseif endforeach endfunction endif endmacro endwhile \
             equal exists foreach function greater if in less macro matches not or return streq \
             strequal target version_equal version_greater version_less while",
        ),
        (Constant, "on off true false"),
    ],
    ignores_case: true,
    strings: &[Quote {
        has_lines: true,
        insert: "",
        ..DOUBLE
    }],
    variables: b"$",
    ..HASHES
};

pub(crate) static MAKE: Syntax = Syntax {
    words: &[(
        Keyword,
        "define else endef endif export ifdef ifeq ifndef ifneq include override undefine unexport \
         vpath",
    )],
    variables: b"$",
    ..HASHES
};

pub(crate) static LUA: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "and break continue do else elseif end for function goto if in local not or repeat return \
             then until while",
        ),
        (Constant, "true false nil"),
        (Variable, "self"),
    ],
    strings: &[DOUBLE, SINGLE],
    is_lua: true,
    ..PLAIN
};

pub(crate) static HASKELL: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "case class data default deriving do else exposing family foreign forall if import in \
             infix infixl infixr instance let mdo module newtype of port qualified rec then type \
             where",
        ),
        (Constant, "True False Nothing"),
    ],
    line_comments: &["--"],
    comment: Some(("{-", "-}")),
    has_nested_comments: true,
    strings: &[TRIPLE, DOUBLE],
    ..PLAIN
};

pub(crate) static SQL: Syntax = Syntax {
    words: &[
        (
            Keyword,
            "add after all alter analyze and any as asc attach autoincrement before begin between by \
             cascade case check collate column commit conflict constraint create cross current \
             database declare default deferred delete desc distinct do drop each else end escape \
             except exclusive execute exists explain fetch filter first following for foreign from \
             full function generated grant group having if ignore immediate in index inner insert \
             instead intersect into is isolation join key last lateral left level like limit local \
             materialized matched merge natural next no not nothing nulls of offset on only or order \
             outer over partition plan pragma preceding primary procedure range recursive references \
             reindex release rename replace restrict returning returns revoke right role rollback row \
             rows savepoint schema select sequence set strict table tables temp temporary then to \
             transaction trigger truncate unbounded union unique update using vacuum values view \
             virtual when where window with within without",
        ),
        (
            Type,
            "bigint blob boolean bytea char character date datetime decimal double float int integer \
             interval json jsonb nchar numeric nvarchar precision real serial smallint text time \
             timestamp timestamptz tinyint uuid varchar varying",
        ),
        (Constant, "true false null"),
    ],
    ignores_case: true,
    line_comments: &["--"],
    comment: Some(("/*", "*/")),
    strings: &[
        Quote {
            escape: None,
            has_lines: true,
            doubles: true,
            ..SINGLE
        },
        Quote {
            escape: None,
            doubles: true,
            kind: Property,
            ..DOUBLE
        },
        Quote {
            has_lines: false,
            kind: Property,
            ..BACKTICK
        },
    ],
    ..PLAIN
};
