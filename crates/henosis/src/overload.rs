//! 函数重载：签名、名字映射与调用点决议。
//!
//! 本模块只做纯逻辑，不依赖任何后端（也不生成任何代码）：
//! - SigType / Signature：参数类型列表的唯一表示；
//! - mangled_name：把签名映射成稳定、无碰撞的函数名；
//! - resolve：按实参静态类型逐个精确匹配，给出「无匹配 / 二义 / 实参未知」三种错误；
//! - Overloads：整个程序的声明表（定义名 + 候选签名）。
//!
//! check、cbackend、llvm、eval 都必须调用这里，不允许各写一套规则。

use crate::parser::{Node, NodeKind};
use std::collections::{HashMap, HashSet};
use std::fmt;

/// `name` 的首字符大小写翻转后的名字（0004「首字母大小写折叠」）。
///
/// 只有函数 / 方法参与折叠；首字符不是字母（数字、下划线、符号）时没有折叠对象。
/// 折叠是**无向**的：`GetName` → `getName`，`getName` → `GetName`。
pub fn fold_first_case(name: &str) -> Option<String> {
    let mut chars = name.chars();
    let first = chars.next()?;
    let mapped = if first.is_lowercase() {
        single_char(first.to_uppercase())
    } else if first.is_uppercase() {
        single_char(first.to_lowercase())
    } else {
        None
    }?;
    let mut out = String::with_capacity(name.len());
    out.push(mapped);
    out.push_str(chars.as_str());
    Some(out)
}

fn single_char(mut chars: impl Iterator<Item = char>) -> Option<char> {
    let first = chars.next()?;
    if chars.next().is_none() {
        Some(first)
    } else {
        None
    }
}

/// 函数 / 方法查表时使用的规范键：把首字母压成小写。
///
/// 只用于「按名字找同一个符号」，**不**用于产物里的名字：mangling 仍然使用声明处
/// 用户写的原名（见 `mangled_name` 的调用方）。
pub fn canonical_fn_name(name: &str) -> String {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let lowered = if first.is_uppercase() {
        single_char(first.to_lowercase()).unwrap_or(first)
    } else {
        first
    };
    let mut out = String::with_capacity(name.len());
    out.push(lowered);
    out.push_str(chars.as_str());
    out
}

/// 两个函数 / 方法名字是否指向同一个符号（首字母折叠后相同）。
pub fn same_fn_name(a: &str, b: &str) -> bool {
    canonical_fn_name(a) == canonical_fn_name(b)
}

/// 在若干「声明时写的名字」里找出与 `requested` 折叠同名的那个。
///
/// 后端生成符号时要用声明处的名字，而调用点可以用任一写法，因此需要这一步反查。
pub fn declared_fn_name<'a>(
    declared: impl IntoIterator<Item = &'a str>,
    requested: &str,
) -> Option<&'a str> {
    declared
        .into_iter()
        .find(|candidate| same_fn_name(candidate, requested))
}

/// 参与重载决议的类型。
///
/// 与 check 的 Vty 一一对应：check 负责「表达式 -> 类型」，这里负责「类型 -> 决议与命名」。
/// Unknown 表示静态上推不出来（不是 None）；它永远匹配不上任何签名，并且会在
/// resolve 的最前面被单独报成「实参类型无法确定」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigType {
    Int,
    Num,
    Text,
    /// 不可变的原始字节序列（ADR 0044 D2：类型拼写 `Bytes`，无简写）。
    Bytes,
    Bool,
    NoneTy,
    List(Box<SigType>),
    Map(Box<SigType>, Box<SigType>),
    Nullable(Box<SigType>),
    Result(Box<SigType>, Box<SigType>),
    Named(String),
    Unknown,
}

impl SigType {
    pub fn is_known(&self) -> bool {
        !matches!(self, SigType::Unknown)
    }

    /// 报错与文档里给人看的写法。
    pub fn describe(&self) -> String {
        match self {
            SigType::Int => "Integer".to_string(),
            SigType::Num => "Number".to_string(),
            SigType::Text => "Text".to_string(),
            SigType::Bytes => "Bytes".to_string(),
            SigType::Bool => "Boolean".to_string(),
            SigType::NoneTy => "None".to_string(),
            SigType::List(inner) => format!("List<{}>", inner.describe()),
            SigType::Map(k, v) => format!("Map<{}, {}>", k.describe(), v.describe()),
            SigType::Nullable(inner) => format!("{}?", inner.describe()),
            SigType::Result(ok, err) => format!("Result<{}, {}>", ok.describe(), err.describe()),
            SigType::Named(name) => name.clone(),
            SigType::Unknown => "?".to_string(),
        }
    }

    /// 名字编码：只使用 [A-Za-z0-9_]（C 标识符安全），且可唯一解码。
    ///
    /// - 内建类型是固定关键字；
    /// - 具名类型写成 T{字节长度}_{转义后的名字}，长度让它自定界；
    /// - 容器类型用固定标签前缀 + 递归编码（List / Map / Result / Opt）。
    ///
    /// 标识符允许连字符与 Unicode（见 lexer），所以名字里的非 ASCII 字母数字一律
    /// 转义成 _XX（下划线自身也转义成 _5F），保证不同名字不会撞到同一个编码。
    fn encode(&self, out: &mut String) {
        match self {
            SigType::Int => out.push_str("Integer"),
            SigType::Num => out.push_str("Number"),
            SigType::Text => out.push_str("Text"),
            SigType::Bytes => out.push_str("Bytes"),
            SigType::Bool => out.push_str("Boolean"),
            SigType::NoneTy => out.push_str("None"),
            SigType::Unknown => out.push_str("Unknown"),
            SigType::Named(name) => {
                let escaped = escape_ident(name);
                out.push('T');
                out.push_str(&escaped.len().to_string());
                out.push('_');
                out.push_str(&escaped);
            }
            SigType::List(inner) => {
                out.push_str("List_");
                inner.encode(out);
            }
            SigType::Map(key, value) => {
                out.push_str("Map_");
                key.encode(out);
                out.push('_');
                value.encode(out);
            }
            SigType::Result(ok, err) => {
                out.push_str("Result_");
                ok.encode(out);
                out.push('_');
                err.encode(out);
            }
            SigType::Nullable(inner) => {
                out.push_str("Opt_");
                inner.encode(out);
            }
        }
    }
}

/// 把标识符里不安全 / 可能与分隔符混淆的字符转义成 _XX。下划线也转义（_5F），
/// 这样转义是单射的，不会出现两个不同的类型名映射到同一个串。
fn escape_ident(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            let mut buffer = [0u8; 4];
            for byte in ch.encode_utf8(&mut buffer).as_bytes() {
                out.push('_');
                out.push_str(&format!("{byte:02X}"));
            }
        }
    }
    out
}

/// 一条声明的签名：函数名 + 参数类型列表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub params: Vec<SigType>,
}

impl Signature {
    pub fn new(name: impl Into<String>, params: Vec<SigType>) -> Self {
        Signature {
            name: name.into(),
            params,
        }
    }

    /// greet(Integer, Text) 形式，用于报错时列出候选。
    pub fn display(&self) -> String {
        let params: Vec<String> = self.params.iter().map(SigType::describe).collect();
        format!("{}({})", self.name, params.join(", "))
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

/// 重载函数在产物里的名字。
///
/// 格式：{name}__{参数个数}[_{类型编码}...]。
///
/// - 参数个数写进名字，零参函数是 f__0；
/// - 每个参数的类型编码自定界（见 SigType::encode），因此不同签名必然得到不同名字；
/// - 只用 [A-Za-z0-9_]，C / LLVM / 解释器三边都能当普通标识符用；
/// - 单条声明**不**加后缀（由 Overloads::declaration_name 保证），避免无谓 churn。
pub fn mangled_name(name: &str, params: &[SigType]) -> String {
    let mut out = String::with_capacity(name.len() + 8 + params.len() * 8);
    out.push_str(name);
    out.push_str("__");
    out.push_str(&params.len().to_string());
    for param in params {
        out.push('_');
        param.encode(&mut out);
    }
    out
}

// ---- 类型标注 -> SigType（事实源：语法树上的类型注解）----

/// 把单个类型名文本转成 SigType（与 check 的内建名映射一致）。
pub fn type_of_name(name: &str) -> SigType {
    // 与 check 完全一致：内建类型名大小写不敏感
    match name.to_lowercase().as_str() {
        "integer" | "int" => SigType::Int,
        "number" | "decimal" | "float" => SigType::Num,
        "text" | "string" => SigType::Text,
        // ADR 0044 D2：类型拼写 `Bytes`，无简写（与 Text 一样大小写不敏感）。
        "bytes" => SigType::Bytes,
        "boolean" | "bool" => SigType::Bool,
        "none" => SigType::NoneTy,
        _ => SigType::Named(name.to_string()),
    }
}

/// 从类型注解节点取类型；泛型与可空标注沿用 check 的既有规则（认不出来一律 Unknown）。
pub fn type_of_type_node(node: &Node) -> SigType {
    // 元组类型（Type 节点没有 text，见 parser::is_tuple_type）：SigType（= ir::Ty）
    // **没有**元组变体。build 侧不支持元组值，加变体只会让两个后端各多一条永远走
    // 不到的分支；落 Unknown 与「推不出来」同一档——元组形参在重载决议里不假装匹配。
    if crate::parser::is_tuple_type(node) {
        return SigType::Unknown;
    }
    match node.kind {
        NodeKind::Type => {
            let base = node.text.clone().unwrap_or_default();
            if node.children.is_empty() {
                return type_of_name(&base);
            }
            let args: Vec<SigType> = node.children.iter().map(type_of_type_node).collect();
            match (base.to_lowercase().as_str(), args.len()) {
                ("list", 1) => SigType::List(Box::new(args[0].clone())),
                ("map", 2) => SigType::Map(Box::new(args[0].clone()), Box::new(args[1].clone())),
                ("result", 2) => {
                    SigType::Result(Box::new(args[0].clone()), Box::new(args[1].clone()))
                }
                _ => SigType::Unknown,
            }
        }
        NodeKind::TypeNullable => {
            let inner = node
                .children
                .first()
                .map(type_of_type_node)
                .unwrap_or(SigType::Unknown);
            if inner.is_known() {
                SigType::Nullable(Box::new(inner))
            } else {
                SigType::Unknown
            }
        }
        NodeKind::DecoratedType => node
            .children
            .first()
            .map(type_of_type_node)
            .unwrap_or(SigType::Unknown),
        _ => SigType::Unknown,
    }
}

/// 节点上直接挂着的类型注解（变量 / 形参 / 函数返回类型）。
pub fn type_of_annotation(node: &Node) -> Option<SigType> {
    node.children
        .iter()
        .find(|c| {
            matches!(
                c.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        })
        .map(type_of_type_node)
}

/// 一个形参的类型：没有注解就是 Unknown（这样的候选永远匹配不上，见 resolve）。
fn param_type(param: &Node) -> SigType {
    type_of_annotation(param).unwrap_or(SigType::Unknown)
}

/// 一条 fn 声明的签名。
pub fn signature_of(fn_node: &Node) -> Signature {
    let name = fn_node.text.clone().unwrap_or_default();
    let params = fn_node
        .children
        .iter()
        .filter(|c| c.kind == NodeKind::Param)
        .map(param_type)
        .collect();
    Signature::new(name, params)
}

// ---- 调用点决议 ----

/// 决议失败的三种情形。Display 就是最终给用户的错误文案。
#[derive(Debug, Clone, PartialEq)]
pub enum ResolveError {
    /// 没有候选接受这组实参类型（包括参数个数对不上）。
    NoMatch {
        arg_types: Vec<SigType>,
        candidates: Vec<Signature>,
    },
    /// 多个候选同时匹配（只有签名重复时才可能出现；重复定义本身另有诊断）。
    Ambiguous {
        matched: Vec<usize>,
        arg_types: Vec<SigType>,
        candidates: Vec<Signature>,
    },
    /// 第 index 个实参的静态类型推不出来，无法决议。
    UnknownArgument {
        index: usize,
        arg_types: Vec<SigType>,
        candidates: Vec<Signature>,
    },
}

fn arg_types_text(arg_types: &[SigType]) -> String {
    let items: Vec<String> = arg_types.iter().map(SigType::describe).collect();
    format!("({})", items.join(", "))
}

fn candidates_text(candidates: &[Signature]) -> String {
    let items: Vec<String> = candidates.iter().map(Signature::display).collect();
    items.join("、")
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolveError::NoMatch {
                arg_types,
                candidates,
            } => write!(
                f,
                "找不到匹配的重载：实参类型是 {}；候选签名：{}",
                arg_types_text(arg_types),
                candidates_text(candidates)
            ),
            ResolveError::Ambiguous {
                matched,
                arg_types,
                candidates,
            } => {
                let chosen: Vec<String> = matched
                    .iter()
                    .filter_map(|index| candidates.get(*index))
                    .map(Signature::display)
                    .collect();
                write!(
                    f,
                    "二义重载：实参类型 {} 同时匹配 {}；候选签名：{}",
                    arg_types_text(arg_types),
                    chosen.join("、"),
                    candidates_text(candidates)
                )
            }
            ResolveError::UnknownArgument {
                index,
                candidates,
                ..
            } => write!(
                f,
                "第 {} 个实参的类型无法确定，无法决议重载；请给该表达式加类型标注；候选签名：{}",
                index + 1,
                candidates_text(candidates)
            ),
        }
    }
}

impl std::error::Error for ResolveError {}

/// 按实参静态类型决议调用点，返回命中的候选下标。
///
/// 规则（与语言约定一致）：
/// 1. 有实参类型是 Unknown -> ResolveError::UnknownArgument（先报，指明第几个）；
/// 2. 参数个数相同、且每个参数类型**精确相等**才算匹配（不做任何隐式提升）；
/// 3. 零个匹配 -> ResolveError::NoMatch；多个匹配 -> ResolveError::Ambiguous。
pub fn resolve(candidates: &[Signature], arg_types: &[SigType]) -> Result<usize, ResolveError> {
    if let Some(index) = arg_types.iter().position(|ty| !ty.is_known()) {
        return Err(ResolveError::UnknownArgument {
            index,
            arg_types: arg_types.to_vec(),
            candidates: candidates.to_vec(),
        });
    }
    let matched: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, candidate)| {
            candidate.params.len() == arg_types.len()
                && candidate
                    .params
                    .iter()
                    .zip(arg_types.iter())
                    .all(|(param, arg)| param == arg)
        })
        .map(|(index, _)| index)
        .collect();
    match matched.len() {
        0 => Err(ResolveError::NoMatch {
            arg_types: arg_types.to_vec(),
            candidates: candidates.to_vec(),
        }),
        1 => Ok(matched[0]),
        _ => Err(ResolveError::Ambiguous {
            matched,
            arg_types: arg_types.to_vec(),
            candidates: candidates.to_vec(),
        }),
    }
}

// ---- 整个程序的声明表 ----

/// 程序里顶层 fn 的声明表。
///
/// 「重载」的判定只看**同名声明是否多于一条**：单条声明保持原名，多条声明每条映射成
/// mangled_name 的唯一名字。参数类型列表完全相同的两条声明属于重复定义，由 symbols 的
/// duplicates 负责报错；这里仍会把它们都当成候选，于是调用点会得到「二义重载」——
/// 两处诊断各自指向真正的问题。
#[derive(Debug, Default)]
pub struct Overloads {
    /// 声明起点（Node::start） -> 产物里的函数名
    names: HashMap<usize, String>,
    /// 函数名 -> 全部声明（按源码顺序）
    declarations: HashMap<String, Vec<Signature>>,
    overloaded: HashSet<String>,
}

impl Overloads {
    /// 只收集顶层 fn：三个后端都只发射顶层函数定义。
    ///
    /// 声明表按**折叠后的规范名**分组：`GetName` 与 `getName` 是同一个符号的两种
    /// 写法。每条 `Signature` 仍保留声明处写的原名，mangling 与产物里的符号因此
    /// 始终使用声明名。
    pub fn from_root(root: &Node) -> Self {
        let mut declarations: HashMap<String, Vec<Signature>> = HashMap::new();
        let mut starts: HashMap<String, Vec<usize>> = HashMap::new();
        for item in &root.children {
            if item.kind != NodeKind::Fn {
                continue;
            }
            if let Some(name) = &item.text {
                let key = canonical_fn_name(name);
                declarations
                    .entry(key.clone())
                    .or_default()
                    .push(signature_of(item));
                starts.entry(key).or_default().push(item.start);
            }
        }
        let mut names = HashMap::new();
        let mut overloaded = HashSet::new();
        for (key, signatures) in &declarations {
            let is_overloaded = signatures.len() > 1;
            if is_overloaded {
                overloaded.insert(key.clone());
            }
            let mut by_start = starts.get(key).cloned().unwrap_or_default();
            by_start.sort_unstable();
            for (signature, start) in signatures.iter().zip(by_start) {
                let target = if is_overloaded {
                    // 声明名参与 mangling：调用哪种写法都落到同一个产物符号。
                    mangled_name(&signature.name, &signature.params)
                } else {
                    signature.name.clone()
                };
                names.insert(start, target);
            }
        }
        Overloads {
            names,
            declarations,
            overloaded,
        }
    }

    pub fn is_overloaded(&self, name: &str) -> bool {
        self.overloaded.contains(&canonical_fn_name(name))
    }

    pub fn declaration_count(&self, name: &str) -> usize {
        self.declarations
            .get(&canonical_fn_name(name))
            .map(|list| list.len())
            .unwrap_or(0)
    }

    /// 同名函数的全部候选签名。未知名字返回空切片。
    pub fn candidates(&self, name: &str) -> &[Signature] {
        self.declarations
            .get(&canonical_fn_name(name))
            .map(|list| list.as_slice())
            .unwrap_or(&[])
    }

    /// 某条声明在产物里的函数名；单条声明就是原名，重载是按签名 mangling 后的名字。
    pub fn declaration_name(&self, start: usize) -> Option<&str> {
        self.names.get(&start).map(|name| name.as_str())
    }

    /// 把调用点决议成产物里的函数名。
    ///
    /// 非重载名字直接给出声明处的名字（调用点可以写折叠后的另一种写法）；
    /// 真正的重载才按实参类型决议，mangling 仍然从声明的原名出发。
    pub fn resolve_call(&self, name: &str, arg_types: &[SigType]) -> Result<String, ResolveError> {
        let candidates = self.candidates(name);
        if !self.is_overloaded(name) {
            return Ok(candidates
                .first()
                .map(|signature| signature.name.clone())
                .unwrap_or_else(|| name.to_string()));
        }
        let index = resolve(candidates, arg_types)?;
        Ok(mangled_name(
            &candidates[index].name,
            &candidates[index].params,
        ))
    }

    /// 重载名字的调用点决议，返回候选下标（解释器按声明顺序取函数体）。
    pub fn resolve_index(&self, name: &str, arg_types: &[SigType]) -> Result<usize, ResolveError> {
        resolve(self.candidates(name), arg_types)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn signature(name: &str, params: &[SigType]) -> Signature {
        Signature::new(name, params.to_vec())
    }

    fn source_signatures(src: &str) -> Overloads {
        Overloads::from_root(&parse(src).root)
    }

    #[test]
    fn resolve_picks_the_exact_signature() {
        let candidates = vec![
            signature("f", &[SigType::Int]),
            signature("f", &[SigType::Text]),
            signature("f", &[SigType::Int, SigType::Int]),
        ];
        assert_eq!(resolve(&candidates, &[SigType::Int]).unwrap(), 0);
        assert_eq!(resolve(&candidates, &[SigType::Text]).unwrap(), 1);
        assert_eq!(
            resolve(&candidates, &[SigType::Int, SigType::Int]).unwrap(),
            2
        );
    }

    #[test]
    fn no_implicit_numeric_widening() {
        let candidates = vec![signature("f", &[SigType::Num])];
        let error = resolve(&candidates, &[SigType::Int]).unwrap_err();
        assert!(matches!(error, ResolveError::NoMatch { .. }), "{error:?}");
        assert!(error.to_string().contains("候选签名：f(Number)"), "{error}");
        assert!(error.to_string().contains("(Integer)"), "{error}");
    }

    #[test]
    fn ambiguity_is_reported_with_every_matching_candidate() {
        let candidates = vec![
            signature("f", &[SigType::Int]),
            signature("f", &[SigType::Int]),
        ];
        let error = resolve(&candidates, &[SigType::Int]).unwrap_err();
        assert!(matches!(error, ResolveError::Ambiguous { .. }), "{error:?}");
        assert!(error.to_string().contains("二义重载"), "{error}");
        // 两个候选各出现两次：一次在「同时匹配」，一次在「候选签名」
        assert_eq!(error.to_string().matches("f(Integer)").count(), 4);
    }

    #[test]
    fn unknown_argument_names_its_position() {
        let candidates = vec![
            signature("f", &[SigType::Int, SigType::Text]),
            signature("f", &[SigType::Text, SigType::Text]),
        ];
        let error = resolve(&candidates, &[SigType::Int, SigType::Unknown]).unwrap_err();
        assert!(matches!(
            error,
            ResolveError::UnknownArgument { index: 1, .. }
        ));
        assert!(error.to_string().contains("第 2 个实参"), "{error}");
    }

    #[test]
    fn unknown_parameter_never_matches() {
        // 泛型参数（T）在现阶段是 Unknown：它不能假装匹配任何实参。
        let candidates = vec![signature("f", &[SigType::Unknown])];
        let error = resolve(&candidates, &[SigType::Int]).unwrap_err();
        assert!(matches!(error, ResolveError::NoMatch { .. }), "{error:?}");
    }

    #[test]
    fn mangle_is_stable_and_distinct() {
        let signatures: Vec<Vec<SigType>> = vec![
            vec![],
            vec![SigType::Int],
            vec![SigType::Text],
            vec![SigType::Num],
            vec![SigType::Bool],
            vec![SigType::Int, SigType::Int],
            vec![SigType::Int, SigType::Text],
            vec![SigType::List(Box::new(SigType::Int))],
            vec![SigType::List(Box::new(SigType::Text))],
            vec![SigType::Map(Box::new(SigType::Text), Box::new(SigType::Int))],
            vec![SigType::Nullable(Box::new(SigType::Int))],
            vec![SigType::Named("Person".to_string())],
            vec![SigType::Named("Person-Id".to_string())],
            vec![SigType::Named("Person_Id".to_string())],
        ];
        let names: Vec<String> = signatures
            .iter()
            .map(|params| mangled_name("f", params))
            .collect();
        for (index, params) in signatures.iter().enumerate() {
            assert_eq!(
                names[index],
                mangled_name("f", params),
                "同一签名必须映射到同一个名字"
            );
        }
        let unique: HashSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "不同签名撞名了: {names:?}");
        assert_eq!(names[0], "f__0");
        assert_eq!(names[1], "f__1_Integer");
        assert_eq!(names[2], "f__1_Text");
        assert_eq!(names[5], "f__2_Integer_Integer");
        // 名字里只允许 C 标识符字符
        for name in &names {
            assert!(
                name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "{name} 含非 C 标识符字符"
            );
        }
    }

    #[test]
    fn fold_first_case_swaps_the_first_letter_only() {
        assert_eq!(fold_first_case("GetName").as_deref(), Some("getName"));
        assert_eq!(fold_first_case("getName").as_deref(), Some("GetName"));
        assert_eq!(fold_first_case("A").as_deref(), Some("a"));
        assert_eq!(fold_first_case("a").as_deref(), Some("A"));
        assert_eq!(fold_first_case("get"), Some("Get".to_string()));
        assert_eq!(fold_first_case("_getName"), None);
        assert_eq!(fold_first_case("1name"), None);
        assert_eq!(fold_first_case(""), None);
        assert!(same_fn_name("GetName", "getName"));
        assert!(!same_fn_name("GetName", "getname"));
        assert_eq!(canonical_fn_name("GetName"), "getName");
        assert_eq!(canonical_fn_name("getName"), "getName");
        assert_eq!(canonical_fn_name("_Get"), "_Get");
    }

    /// 元组形参在签名里是 Unknown（ir::Ty 没有元组变体，见 type_of_type_node）。
    #[test]
    fn tuple_parameter_has_no_signature_type() {
        let overloads = source_signatures("fn f(p: (Integer, Text)) -> Integer => 0\n");
        assert_eq!(overloads.candidates("f")[0].params[0], SigType::Unknown);
    }

    #[test]
    fn folded_names_are_one_declaration() {
        let overloads = source_signatures("fn GetName() -> Integer => 1\n");
        assert!(!overloads.is_overloaded("getName"));
        assert_eq!(overloads.declaration_count("getName"), 1);
        // 调用点写折叠后的名字，产物里仍用声明名。
        assert_eq!(
            overloads.resolve_call("getName", &[]).unwrap(),
            "GetName"
        );
    }

    #[test]
    fn folded_names_share_overloads_but_keep_declared_mangling() {
        let overloads = source_signatures(
            "fn getValue(a: Integer) -> Integer => a\nfn GetValue(a: Text) -> Text => a\n",
        );
        assert!(overloads.is_overloaded("getValue"));
        assert!(overloads.is_overloaded("GetValue"));
        assert_eq!(
            overloads
                .resolve_call("GetValue", &[SigType::Int])
                .unwrap(),
            "getValue__1_Integer"
        );
        assert_eq!(
            overloads
                .resolve_call("getValue", &[SigType::Text])
                .unwrap(),
            "GetValue__1_Text"
        );
        assert!(overloads
            .resolve_call("GetValue", &[SigType::Bool])
            .is_err());
    }

    #[test]
    fn single_declaration_keeps_its_name() {
        let overloads = source_signatures("fn greet(a: Integer) -> Integer => a\n");
        assert!(!overloads.is_overloaded("greet"));
        assert_eq!(
            overloads.resolve_call("greet", &[SigType::Int]).unwrap(),
            "greet"
        );
    }

    #[test]
    fn overloaded_declarations_are_mangled_from_the_source() {
        let overloads = source_signatures(
            "fn greet(a: Integer) -> Integer => a\nfn greet(b: Text) -> Text => b\n",
        );
        assert!(overloads.is_overloaded("greet"));
        assert_eq!(
            overloads.resolve_call("greet", &[SigType::Int]).unwrap(),
            "greet__1_Integer"
        );
        assert_eq!(
            overloads.resolve_call("greet", &[SigType::Text]).unwrap(),
            "greet__1_Text"
        );
        assert!(overloads.resolve_call("greet", &[SigType::Bool]).is_err());
    }
}
