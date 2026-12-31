//! Static ("early") errors that the parser itself does not report: duplicate and conflicting
//! declarations, reserved words used as identifiers in strict / generator / async code,
//! invalid `break`/`continue` targets, misplaced declarations, private-name rules and the like.
//! Runs over the finished syntax tree, so it never changes what a valid program means.
use super::ast::*;
use super::parser::Interner;
use alloc::{format, string::String, vec, vec::Vec};

type R = Result<(), String>;

#[derive(Clone)]
struct Cx {
    strict: bool,
    is_gen: bool,
    is_async: bool,
    module: bool,
    /// Inside a class static block (`await` is reserved, `arguments` forbidden).
    static_block: bool,
    /// (label, labels an iteration statement)
    labels: Vec<(Name, bool)>,
    in_loop: bool,
    in_switch: bool,
    /// `super()` is allowed (derived constructor or arrow within one).
    super_call: bool,
    /// `super.x` is allowed (any method, field initializer or static block).
    super_prop: bool,
}

struct Checker<'a> {
    names: &'a Interner,
    /// Private names declared by the enclosing classes, innermost last.
    privates: Vec<Vec<String>>,
    /// The next statement is a module/script top-level statement (where import/export may stand).
    at_top: bool,
}

fn err<T>(msg: &str) -> Result<T, String> {
    Err(format!("SyntaxError: {msg}"))
}

const STRICT_RESERVED: &[&str] = &["implements", "interface", "let", "package", "private", "protected", "public", "static", "yield"];

pub fn check_program(p: &Program, names: &Interner) -> R {
    let strict = p.is_module || has_use_strict(&p.body.stmts);
    let cx = Cx {
        strict,
        is_gen: false,
        is_async: p.is_module,
        module: p.is_module,
        static_block: false,
        labels: Vec::new(),
        in_loop: false,
        in_switch: false,
        super_call: true,
        super_prop: true,
    };
    let mut c = Checker { names, privates: Vec::new(), at_top: false };
    c.top_level(&p.body.stmts, &[], &cx, true)?;
    for s in &p.body.stmts {
        c.at_top = p.is_module;
        c.stmt(s, &cx)?;
    }
    Ok(())
}

fn has_use_strict(stmts: &[Stmt]) -> bool {
    for s in stmts {
        match s {
            Stmt::Expr(Expr::Str(v)) => {
                if &**v == "use strict" {
                    return true;
                }
            }
            _ => return false,
        }
    }
    false
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(i) => unparen(i),
        e => e,
    }
}

impl<'a> Checker<'a> {
    fn s(&self, n: Name) -> &str {
        self.names.get(n)
    }

    /// An identifier used as a reference, binding or label.
    fn ident(&self, n: Name, cx: &Cx) -> R {
        let s = self.s(n);
        if cx.strict && STRICT_RESERVED.contains(&s) {
            return err(&format!("Unexpected strict mode reserved word '{s}'"));
        }
        if s == "yield" && cx.is_gen {
            return err("'yield' is not a valid identifier in a generator");
        }
        if s == "await" && (cx.is_async || cx.module || cx.static_block) {
            return err("'await' is not a valid identifier here");
        }
        Ok(())
    }

    fn binding(&self, n: Name, cx: &Cx) -> R {
        self.ident(n, cx)?;
        let s = self.s(n);
        if cx.strict && (s == "eval" || s == "arguments") {
            return err(&format!("Unexpected eval or arguments in strict mode"));
        }
        if s == "let" && false {
            return err("let is disallowed as a lexically bound name");
        }
        Ok(())
    }

    fn pat(&mut self, p: &Pat, cx: &Cx, bind: bool) -> R {
        match p {
            Pat::Ident(n) => {
                if bind { self.binding(*n, cx) } else { self.binding(*n, cx) }
            }
            Pat::Expr(e) => self.expr(e, cx),
            Pat::Array(elems, rest) => {
                for e in elems.iter().flatten() {
                    self.pat(&e.pat, cx, bind)?;
                    if let Some(d) = &e.default {
                        self.expr(d, cx)?;
                    }
                }
                if let Some(r) = rest {
                    self.pat(r, cx, bind)?;
                }
                Ok(())
            }
            Pat::Object(props, rest) => {
                for pr in props {
                    self.key(&pr.key, cx)?;
                    self.pat(&pr.pat, cx, bind)?;
                    if let Some(d) = &pr.default {
                        self.expr(d, cx)?;
                    }
                }
                if let Some(r) = rest {
                    self.pat(r, cx, bind)?;
                }
                Ok(())
            }
        }
    }

    fn key(&mut self, k: &PropKey, cx: &Cx) -> R {
        if let PropKey::Computed(e) = k {
            self.expr(e, cx)?;
        }
        Ok(())
    }

    /// Lexical vs var conflicts for a function body / script top level (functions are var-scoped there).
    fn top_level(&self, stmts: &[Stmt], params: &[Name], cx: &Cx, script: bool) -> R {
        let mut lex: Vec<Name> = Vec::new();
        for s in stmts {
            lexical_names(s, &mut lex, false);
        }
        if let Some(d) = first_dup(&lex) {
            return err(&format!("Identifier '{}' has already been declared", self.s(d)));
        }
        let mut vars = Vec::new();
        for s in stmts {
            var_names(s, &mut vars, true);
        }
        for n in &lex {
            if vars.contains(n) || params.contains(n) {
                return err(&format!("Identifier '{}' has already been declared", self.s(*n)));
            }
        }
        let _ = (cx, script);
        Ok(())
    }

    /// Block-level conflicts: lexical duplicates (Annex B tolerates sloppy plain function pairs) and lexical vs var.
    fn block_scope(&self, stmts: &[Stmt], extra_lex: &[Name], cx: &Cx) -> R {
        let mut lex: Vec<Name> = Vec::new();
        let mut plain_fns: Vec<Name> = Vec::new();
        for s in stmts {
            lexical_names(s, &mut lex, true);
            if let Stmt::Func(f) = s {
                if !f.is_async && !f.is_generator {
                    if let Some(n) = f.name {
                        plain_fns.push(n);
                    }
                }
            }
        }
        for (i, n) in lex.iter().enumerate() {
            if lex[..i].contains(n) {
                let both_plain = plain_fns.iter().filter(|m| *m == n).count() >= 2 && lex.iter().filter(|m| *m == n).count() == plain_fns.iter().filter(|m| *m == n).count();
                if cx.strict || !both_plain {
                    return err(&format!("Identifier '{}' has already been declared", self.s(*n)));
                }
            }
        }
        let mut vars = Vec::new();
        for s in stmts {
            var_names(s, &mut vars, false);
        }
        for n in &lex {
            if vars.contains(n) || extra_lex.contains(n) {
                return err(&format!("Identifier '{}' has already been declared", self.s(*n)));
            }
        }
        Ok(())
    }

    fn body_stmt(&mut self, s: &Stmt, cx: &Cx, is_if: bool) -> R {
        match s {
            Stmt::Var(VarKind::Let | VarKind::Const, _) | Stmt::Class(_) => return err("Lexical declaration cannot appear in a single-statement context"),
            Stmt::Func(f) => {
                if !is_if || cx.strict || f.is_async || f.is_generator {
                    return err("In strict mode code, functions can only be declared at top level or inside a block");
                }
            }
            Stmt::Labeled(_, inner) if !is_if => {
                let mut i: &Stmt = inner;
                while let Stmt::Labeled(_, x) = i {
                    i = x;
                }
                if matches!(i, Stmt::Func(_)) {
                    return err("Labelled function declaration not allowed as the body of a loop");
                }
            }
            _ => {}
        }
        self.stmt(s, cx)
    }

    fn stmts(&mut self, ss: &[Stmt], cx: &Cx) -> R {
        for s in ss {
            self.stmt(s, cx)?;
        }
        Ok(())
    }

    fn block(&mut self, b: &Block, cx: &Cx) -> R {
        self.block_scope(&b.stmts, &[], cx)?;
        self.stmts(&b.stmts, cx)
    }

    fn stmt(&mut self, s: &Stmt, cx: &Cx) -> R {
        let top = core::mem::take(&mut self.at_top);
        if !top && matches!(s, Stmt::Import { .. } | Stmt::ExportNamed { .. } | Stmt::ExportDecl(..) | Stmt::ExportDefault(_) | Stmt::ExportAll(..)) {
            return err("import and export may only appear at the top level of a module");
        }
        match s {
            Stmt::Expr(e) | Stmt::Throw(e) => self.expr(e, cx),
            Stmt::Var(_, decls) => {
                for (p, init) in decls {
                    self.pat(p, cx, true)?;
                    if let Some(i) = init {
                        self.expr(i, cx)?;
                    }
                }
                let mut ns = Vec::new();
                if let Stmt::Var(k, _) = s {
                    if *k != VarKind::Var {
                        for (p, _) in decls {
                            crate::js::parser::pat_names(p, &mut ns);
                        }
                        if ns.iter().any(|n| self.s(*n) == "let") {
                            return err("let is disallowed as a lexically bound name");
                        }
                    }
                }
                Ok(())
            }
            Stmt::Func(f) => self.func(f, cx, false),
            Stmt::Class(c) => self.class(c, cx),
            Stmt::Return(e) => match e {
                Some(e) => self.expr(e, cx),
                None => Ok(()),
            },
            Stmt::If(t, a, b) => {
                self.expr(t, cx)?;
                self.body_stmt(a, cx, true)?;
                if let Some(b) = b {
                    self.body_stmt(b, cx, true)?;
                }
                Ok(())
            }
            Stmt::Block(b) => self.block(b, cx),
            Stmt::For { init, test, update, body, .. } => {
                let mut lexn = Vec::new();
                if let Some(i) = init {
                    match i {
                        ForInit::Var(k, decls) => {
                            for (p, e) in decls {
                                self.pat(p, cx, true)?;
                                if let Some(e) = e {
                                    self.expr(e, cx)?;
                                }
                                if *k != VarKind::Var {
                                    crate::js::parser::pat_names(p, &mut lexn);
                                }
                            }
                        }
                        ForInit::Expr(e) => self.expr(e, cx)?,
                    }
                }
                if let Some(d) = first_dup(&lexn) {
                    return err(&format!("Identifier '{}' has already been declared", self.s(d)));
                }
                if lexn.iter().any(|n| self.s(*n) == "let") {
                    return err("let is disallowed as a lexically bound name");
                }
                let mut vars = Vec::new();
                var_names(body, &mut vars, false);
                if lexn.iter().any(|n| vars.contains(n)) {
                    return err("Identifier has already been declared");
                }
                if let Some(t) = test {
                    self.expr(t, cx)?;
                }
                if let Some(u) = update {
                    self.expr(u, cx)?;
                }
                self.loop_body(body, cx)
            }
            Stmt::ForIn { head, obj, body } => {
                self.for_head(head, body, cx)?;
                self.expr(obj, cx)?;
                self.loop_body(body, cx)
            }
            Stmt::ForOf { head, iter, body, .. } => {
                self.for_head(head, body, cx)?;
                self.expr(iter, cx)?;
                self.loop_body(body, cx)
            }
            Stmt::While(t, body) => {
                self.expr(t, cx)?;
                self.loop_body(body, cx)
            }
            Stmt::DoWhile(body, t) => {
                self.loop_body(body, cx)?;
                self.expr(t, cx)
            }
            Stmt::With(e, body) => {
                if cx.strict {
                    return err("Strict mode code may not include a with statement");
                }
                self.expr(e, cx)?;
                let mut c2 = cx.clone();
                c2.labels.clear();
                c2.labels.extend(cx.labels.iter().cloned());
                self.body_stmt(body, &c2, false)
            }
            Stmt::Break(l) => match l {
                Some(l) => {
                    if !cx.labels.iter().any(|(m, _)| m == l) {
                        return err(&format!("Undefined label '{}'", self.s(*l)));
                    }
                    Ok(())
                }
                None => {
                    if !cx.in_loop && !cx.in_switch {
                        return err("Illegal break statement");
                    }
                    Ok(())
                }
            },
            Stmt::Continue(l) => {
                if !cx.in_loop {
                    return err("Illegal continue statement: no surrounding iteration statement");
                }
                if let Some(l) = l {
                    if !cx.labels.iter().any(|(m, is_loop)| m == l && *is_loop) {
                        return err(&format!("Illegal continue statement: '{}' does not denote an iteration statement", self.s(*l)));
                    }
                }
                Ok(())
            }
            Stmt::Try { block, param, handler, finalizer } => {
                self.block(block, cx)?;
                if let Some(h) = handler {
                    let mut pn = Vec::new();
                    if let Some(p) = param {
                        self.pat(p, cx, true)?;
                        crate::js::parser::pat_names(p, &mut pn);
                        if let Some(d) = first_dup(&pn) {
                            return err(&format!("Identifier '{}' has already been declared", self.s(d)));
                        }
                    }
                    // a simple `catch (e)` may be redeclared by `var e` (Annex B), never by a lexical one
                    self.block_scope(&h.stmts, &pn, cx)?;
                    self.stmts(&h.stmts, cx)?;
                }
                if let Some(f) = finalizer {
                    self.block(f, cx)?;
                }
                Ok(())
            }
            Stmt::Switch { disc, cases, .. } => {
                self.expr(disc, cx)?;
                let all: Vec<&Stmt> = cases.iter().flat_map(|c| c.body.iter()).collect();
                let flat: Vec<Stmt> = Vec::new();
                let _ = flat;
                // conflicts across the whole case block
                {
                    let mut lex = Vec::new();
                    let mut plain = Vec::new();
                    for s in &all {
                        lexical_names(s, &mut lex, true);
                        if let Stmt::Func(f) = s {
                            if !f.is_async && !f.is_generator {
                                if let Some(n) = f.name {
                                    plain.push(n);
                                }
                            }
                        }
                    }
                    for (i, n) in lex.iter().enumerate() {
                        if lex[..i].contains(n) {
                            let np = plain.iter().filter(|m| *m == n).count();
                            let nl = lex.iter().filter(|m| *m == n).count();
                            if cx.strict || !(np >= 2 && np == nl) {
                                return err(&format!("Identifier '{}' has already been declared", self.s(*n)));
                            }
                        }
                    }
                    let mut vars = Vec::new();
                    for s in &all {
                        var_names(s, &mut vars, false);
                    }
                    if lex.iter().any(|n| vars.contains(n)) {
                        return err("Identifier has already been declared");
                    }
                }
                let mut c2 = cx.clone();
                c2.in_switch = true;
                for c in cases {
                    if let Some(t) = &c.test {
                        self.expr(t, cx)?;
                    }
                    self.stmts(&c.body, &c2)?;
                }
                Ok(())
            }
            Stmt::Labeled(l, body) => {
                self.ident(*l, cx)?;
                if cx.labels.iter().any(|(m, _)| m == l) {
                    return err(&format!("Label '{}' has already been declared", self.s(*l)));
                }
                let mut inner: &Stmt = body;
                while let Stmt::Labeled(_, x) = inner {
                    inner = x;
                }
                let is_loop = matches!(inner, Stmt::For { .. } | Stmt::ForIn { .. } | Stmt::ForOf { .. } | Stmt::While(..) | Stmt::DoWhile(..));
                let mut c2 = cx.clone();
                c2.labels.push((*l, is_loop));
                match &**body {
                    Stmt::Var(VarKind::Let | VarKind::Const, _) | Stmt::Class(_) => err("Lexical declaration cannot appear in a single-statement context"),
                    Stmt::Func(f) if cx.strict || f.is_async || f.is_generator => err("In strict mode code, functions can only be declared at top level or inside a block"),
                    b => self.stmt(b, &c2),
                }
            }
            Stmt::Empty => Ok(()),
            Stmt::Import { specs, .. } => {
                for sp in specs {
                    let n = match sp {
                        ImportSpec::Default(n) | ImportSpec::Namespace(n) | ImportSpec::Named(_, n) => *n,
                    };
                    self.binding(n, cx)?;
                }
                Ok(())
            }
            Stmt::ExportNamed { .. } | Stmt::ExportAll(..) => Ok(()),
            Stmt::ExportDecl(d, _) => self.stmt(d, cx),
            Stmt::ExportDefault(e) => self.expr(e, cx),
        }
    }

    fn for_head(&mut self, head: &ForHead, body: &Stmt, cx: &Cx) -> R {
        match head {
            ForHead::Var(k, p) => {
                self.pat(p, cx, true)?;
                if *k != VarKind::Var {
                    let mut ns = Vec::new();
                    crate::js::parser::pat_names(p, &mut ns);
                    if let Some(d) = first_dup(&ns) {
                        return err(&format!("Identifier '{}' has already been declared", self.s(d)));
                    }
                    if ns.iter().any(|n| self.s(*n) == "let") {
                        return err("let is disallowed as a lexically bound name");
                    }
                    let mut vars = Vec::new();
                    var_names(body, &mut vars, false);
                    if ns.iter().any(|n| vars.contains(n)) {
                        return err("Identifier has already been declared");
                    }
                }
                Ok(())
            }
            ForHead::Pat(p) => self.pat(p, cx, false),
        }
    }

    fn loop_body(&mut self, body: &Stmt, cx: &Cx) -> R {
        let mut c2 = cx.clone();
        c2.in_loop = true;
        self.body_stmt(body, &c2, false)
    }

    fn args(&mut self, a: &[ArgElem], cx: &Cx) -> R {
        for x in a {
            match x {
                ArgElem::Expr(e) | ArgElem::Spread(e) => self.expr(e, cx)?,
            }
        }
        Ok(())
    }

    fn private_known(&self, name: &str) -> bool {
        self.privates.iter().any(|s| s.iter().any(|n| n == name))
    }

    fn expr(&mut self, e: &Expr, cx: &Cx) -> R {
        match e {
            Expr::Num(_) | Expr::BigInt(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null | Expr::This | Expr::Regex(..) | Expr::NewTarget | Expr::ImportMeta => Ok(()),
            Expr::Ident(n) => self.ident(*n, cx),
            Expr::Template(_, es) => {
                for x in es {
                    self.expr(x, cx)?;
                }
                Ok(())
            }
            Expr::Tagged(t, _, es) => {
                self.expr(t, cx)?;
                for x in es {
                    self.expr(x, cx)?;
                }
                Ok(())
            }
            Expr::Array(items) => {
                for x in items.iter().flatten() {
                    match x {
                        ArgElem::Expr(e) | ArgElem::Spread(e) => self.expr(e, cx)?,
                    }
                }
                Ok(())
            }
            Expr::Object(props) => {
                for p in props {
                    self.key(&p.key, cx)?;
                    match &p.value {
                        PropValue::Value(e) | PropValue::Spread(e) => self.expr(e, cx)?,
                        PropValue::Getter(f) | PropValue::Setter(f) | PropValue::Method(f) => self.func(f, cx, true)?,
                        PropValue::ShorthandDefault(..) => return err("Invalid shorthand property initializer"),
                    }
                }
                Ok(())
            }
            Expr::Function(f) => self.func(f, cx, true),
            Expr::Class(c) => self.class(c, cx),
            Expr::Unary(op, x) => {
                if *op == UnOp::Delete {
                    match unparen(x) {
                        Expr::PrivateMember { .. } => return err("Private fields can not be deleted"),
                        Expr::Ident(_) if cx.strict => return err("Delete of an unqualified identifier in strict mode."),
                        Expr::OptChain(inner) if matches!(unparen(inner), Expr::PrivateMember { .. }) => return err("Private fields can not be deleted"),
                        _ => {}
                    }
                }
                self.expr(x, cx)
            }
            Expr::Update { target, .. } => {
                match unparen(target) {
                    Expr::Ident(n) => self.binding(*n, cx)?,
                    Expr::Member { .. } | Expr::Dot { .. } | Expr::PrivateMember { .. } | Expr::SuperDot(_) | Expr::SuperMember(_) => {}
                    Expr::Call { .. } if !cx.strict => {}
                    _ => return err("Invalid left-hand side expression in update operation"),
                }
                self.expr(target, cx)
            }
            Expr::Binary(_, a, b) | Expr::Logical(_, a, b) => {
                self.expr(a, cx)?;
                self.expr(b, cx)
            }
            Expr::Assign(_, p, v) => {
                self.pat(p, cx, false)?;
                self.expr(v, cx)
            }
            Expr::Cond(a, b, c) => {
                self.expr(a, cx)?;
                self.expr(b, cx)?;
                self.expr(c, cx)
            }
            Expr::Call { callee, args, .. } => {
                self.expr(callee, cx)?;
                self.args(args, cx)
            }
            Expr::New(c, args) => {
                self.expr(c, cx)?;
                self.args(args, cx)
            }
            Expr::Member { obj, prop, .. } => {
                self.expr(obj, cx)?;
                self.expr(prop, cx)
            }
            Expr::Dot { obj, .. } => self.expr(obj, cx),
            Expr::PrivateName(name) => {
                if !self.privates.is_empty() && !self.private_known(name) {
                    return err(&format!("Private field '#{name}' must be declared in an enclosing class"));
                }
                Ok(())
            }
            Expr::PrivateMember { obj, name, .. } => {
                // outside any class the names may come from code around a direct eval, so only check inside
                if !self.privates.is_empty() && !self.private_known(name) {
                    return err(&format!("Private field '#{name}' must be declared in an enclosing class"));
                }
                self.expr(obj, cx)
            }
            Expr::SuperMember(x) => {
                if !cx.super_prop {
                    return err("'super' keyword unexpected here");
                }
                self.expr(x, cx)
            }
            Expr::OptChain(x) | Expr::Paren(x) | Expr::Await(x) | Expr::ImportCall(x) => self.expr(x, cx),
            Expr::ImportCallOpts(a, b) => {
                self.expr(a, cx)?;
                self.expr(b, cx)
            }
            Expr::Seq(es) => {
                for x in es {
                    self.expr(x, cx)?;
                }
                Ok(())
            }
            Expr::Yield(x, _) => match x {
                Some(x) => self.expr(x, cx),
                None => Ok(()),
            },
            Expr::SuperCall(a) => {
                if !cx.super_call {
                    return err("'super' keyword unexpected here");
                }
                self.args(a, cx)
            }
            Expr::SuperDot(_) => {
                if !cx.super_prop {
                    return err("'super' keyword unexpected here");
                }
                Ok(())
            }
        }
    }

    fn class(&mut self, c: &ClassDef, cx: &Cx) -> R {
        let mut cc = cx.clone();
        cc.strict = true;
        if let Some(n) = c.name {
            self.binding(n, &cc)?;
        }
        if let Some(s) = &c.superclass {
            self.expr(s, &cc)?;
        }
        // private names: unique, except one getter + one setter of the same staticness
        let mut decl: Vec<(String, u8, bool)> = Vec::new(); // (name, 0 other / 1 get / 2 set, static)
        for m in &c.members {
            if let PropKey::Private(n) = &m.key {
                if &**n == "constructor" {
                    return err("Classes may not have a private field named '#constructor'");
                }
                let k = match m.kind {
                    ClassMemberKind::Getter(_) => 1,
                    ClassMemberKind::Setter(_) => 2,
                    _ => 0,
                };
                for (dn, dk, ds) in &decl {
                    if dn == &**n {
                        let pair = (*dk == 1 && k == 2 || *dk == 2 && k == 1) && *ds == m.is_static;
                        if !pair {
                            return err(&format!("Identifier '#{n}' has already been declared"));
                        }
                    }
                }
                decl.push((String::from(&**n), k, m.is_static));
            }
        }
        self.privates.push(decl.into_iter().map(|d| d.0).collect());
        let r = (|| -> R {
            if let Some(f) = &c.ctor {
                let mut fc = cc.clone();
                fc.super_call = f.kind == FnKind::DerivedCtor;
                fc.super_prop = true;
                self.func_in(f, &fc)?;
            }
            for m in &c.members {
                self.key(&m.key, &cc)?;
                if let PropKey::Name(n) = &m.key {
                    if m.is_static && &**n == "prototype" {
                        return err("Classes may not have a static property named 'prototype'");
                    }
                    if !m.is_static && &**n == "constructor" && matches!(m.kind, ClassMemberKind::Field(_) | ClassMemberKind::Getter(_) | ClassMemberKind::Setter(_)) {
                        return err("Class constructor may not be an accessor or field");
                    }
                    if m.is_static && &**n == "constructor" && matches!(m.kind, ClassMemberKind::Field(_)) {
                        return err("Classes may not have a field named 'constructor'");
                    }
                }
                let mut mc = cc.clone();
                mc.super_call = false;
                mc.super_prop = true;
                mc.labels.clear();
                mc.in_loop = false;
                mc.in_switch = false;
                match &m.kind {
                    ClassMemberKind::Method(f) | ClassMemberKind::Getter(f) | ClassMemberKind::Setter(f) => self.func_in(f, &mc)?,
                    ClassMemberKind::Field(Some(e)) => {
                        mc.is_gen = false;
                        mc.is_async = false;
                        if contains_arguments(e, self.names) {
                            return err("'arguments' is not allowed in class field initializer or static initialization block");
                        }
                        if contains_super_call(e) {
                            return err("'super' keyword unexpected here");
                        }
                        self.expr(e, &mc)?
                    }
                    ClassMemberKind::Field(None) => {}
                    ClassMemberKind::StaticBlock(b) => {
                        mc.is_gen = false;
                        mc.is_async = false;
                        mc.static_block = true;
                        for s in &b.stmts {
                            if stmt_contains_arguments(s, self.names) {
                                return err("'arguments' is not allowed in class field initializer or static initialization block");
                            }
                        }
                        self.top_level(&b.stmts, &[], &mc, false)?;
                        self.stmts(&b.stmts, &mc)?;
                    }
                }
            }
            Ok(())
        })();
        self.privates.pop();
        r
    }

    fn func(&mut self, f: &FuncDef, cx: &Cx, is_expr: bool) -> R {
        let mut fc = cx.clone();
        if !f.is_arrow {
            fc.super_call = false;
            fc.super_prop = !matches!(f.kind, FnKind::Normal);
        }
        if let Some(n) = f.name {
            if f.kind != FnKind::Normal {
                // method names are property keys, not bindings
            } else if is_expr && !f.is_arrow {
                // a function expression's name is bound inside it
                let mut nc = cx.clone();
                nc.is_gen = f.is_generator;
                nc.is_async = f.is_async || cx.module;
                nc.static_block = false;
                nc.strict = cx.strict || f.strict;
                self.binding(n, &nc)?;
            } else if f.kind == FnKind::Normal {
                let mut nc = cx.clone();
                nc.strict = cx.strict || f.strict;
                self.binding(n, &nc)?;
            }
        }
        self.func_in(f, &fc)
    }

    fn func_in(&mut self, f: &FuncDef, outer: &Cx) -> R {
        let mut cx = outer.clone();
        cx.strict = outer.strict || f.strict;
        if f.is_arrow {
            cx.is_async = f.is_async || outer.module;
            // an arrow keeps the enclosing `yield`/`await` restrictions for its parameters only
            cx.is_gen = false;
            cx.static_block = false;
        } else {
            cx.is_gen = f.is_generator;
            cx.is_async = f.is_async || outer.module;
            cx.static_block = false;
        }
        cx.labels.clear();
        cx.in_loop = false;
        cx.in_switch = false;
        // parameters
        let mut pc = cx.clone();
        if f.is_arrow {
            pc.is_gen = pc.is_gen || outer.is_gen;
            pc.is_async = pc.is_async || outer.is_async;
            pc.static_block = outer.static_block;
        }
        let mut pnames = Vec::new();
        for p in &f.params {
            self.pat(&p.pat, &pc, true)?;
            crate::js::parser::pat_names(&p.pat, &mut pnames);
            if let Some(d) = &p.default {
                if (f.is_generator || (f.is_arrow && outer.is_gen)) && contains_yield(d) {
                    return err("Yield expression not allowed in formal parameter");
                }
                if (f.is_async || (f.is_arrow && outer.is_async)) && contains_await(d) {
                    return err("Illegal await-expression in formal parameters of async function");
                }
                self.expr(d, &pc)?;
            }
        }
        let body_strict_directive = matches!(&f.body, FuncBody::Block(b) if has_use_strict(&b.stmts));
        if body_strict_directive && !f.simple_params {
            return err("Illegal 'use strict' directive in function with non-simple parameter list");
        }
        let strict_any = cx.strict || body_strict_directive;
        let unique = strict_any || !f.simple_params || f.is_arrow || !matches!(f.kind, FnKind::Normal) || f.is_async && false;
        if unique {
            if let Some(d) = first_dup(&pnames) {
                return err(&format!("Duplicate parameter name '{}' not allowed in this context", self.s(d)));
            }
        }
        if strict_any {
            for n in &pnames {
                let s = self.s(*n);
                if s == "eval" || s == "arguments" || STRICT_RESERVED.contains(&s) {
                    return err(&format!("Unexpected eval or arguments in strict mode"));
                }
            }
            if let Some(n) = f.name {
                let s = self.s(n);
                if s == "eval" || s == "arguments" {
                    return err("Unexpected eval or arguments in strict mode");
                }
            }
        }
        cx.strict = strict_any;
        match &f.body {
            FuncBody::Block(b) => {
                self.top_level(&b.stmts, &pnames, &cx, false)?;
                self.stmts(&b.stmts, &cx)
            }
            FuncBody::Expr(e) => self.expr(e, &cx),
        }
    }
}

fn first_dup(v: &[Name]) -> Option<Name> {
    for (i, n) in v.iter().enumerate() {
        if v[..i].contains(n) {
            return Some(*n);
        }
    }
    None
}

/// LexicallyDeclaredNames of one statement of a statement list. `fn_lexical`: function declarations
/// count as lexical (inside blocks) rather than var-scoped (function / script top level).
fn lexical_names(s: &Stmt, out: &mut Vec<Name>, fn_lexical: bool) {
    match s {
        Stmt::Var(VarKind::Let | VarKind::Const, decls) => {
            for (p, _) in decls {
                crate::js::parser::pat_names(p, out);
            }
        }
        Stmt::Class(c) => {
            if let Some(n) = c.name {
                out.push(n);
            }
        }
        Stmt::Func(f) if fn_lexical => {
            if let Some(n) = f.name {
                out.push(n);
            }
        }
        Stmt::Labeled(_, b) if fn_lexical => lexical_names(b, out, fn_lexical),
        Stmt::ExportDecl(d, _) => lexical_names(d, out, fn_lexical),
        Stmt::Import { specs, .. } => {
            for sp in specs {
                out.push(match sp {
                    ImportSpec::Default(n) | ImportSpec::Namespace(n) | ImportSpec::Named(_, n) => *n,
                });
            }
        }
        _ => {}
    }
}

/// VarDeclaredNames, not entering functions. `top`: top-level function declarations are vars.
fn var_names(s: &Stmt, out: &mut Vec<Name>, top: bool) {
    match s {
        Stmt::Var(VarKind::Var, decls) => {
            for (p, _) in decls {
                crate::js::parser::pat_names(p, out);
            }
        }
        Stmt::Func(f) if top => {
            if let Some(n) = f.name {
                out.push(n);
            }
        }
        Stmt::Labeled(_, b) => var_names(b, out, top),
        Stmt::ExportDecl(d, _) => var_names(d, out, top),
        Stmt::If(_, a, b) => {
            var_names(a, out, false);
            if let Some(b) = b {
                var_names(b, out, false);
            }
        }
        Stmt::Block(b) => {
            for x in &b.stmts {
                var_names(x, out, false);
            }
        }
        Stmt::For { init, body, .. } => {
            if let Some(ForInit::Var(VarKind::Var, decls)) = init {
                for (p, _) in decls {
                    crate::js::parser::pat_names(p, out);
                }
            }
            var_names(body, out, false);
        }
        Stmt::ForIn { head, body, .. } | Stmt::ForOf { head, body, .. } => {
            if let ForHead::Var(VarKind::Var, p) = head {
                crate::js::parser::pat_names(p, out);
            }
            var_names(body, out, false);
        }
        Stmt::While(_, b) | Stmt::DoWhile(b, _) | Stmt::With(_, b) => var_names(b, out, false),
        Stmt::Try { block, handler, finalizer, .. } => {
            for x in &block.stmts {
                var_names(x, out, false);
            }
            if let Some(h) = handler {
                for x in &h.stmts {
                    var_names(x, out, false);
                }
            }
            if let Some(f) = finalizer {
                for x in &f.stmts {
                    var_names(x, out, false);
                }
            }
        }
        Stmt::Switch { cases, .. } => {
            for c in cases {
                for x in &c.body {
                    var_names(x, out, false);
                }
            }
        }
        _ => {}
    }
}

// --- "Contains" helpers (stop at function boundaries; arrows are transparent where the spec says so) ---

fn walk_expr(e: &Expr, f: &mut dyn FnMut(&Expr) -> bool, into_arrows: bool) -> bool {
    if f(e) {
        return true;
    }
    let mut w = |x: &Expr| walk_expr(x, f, into_arrows);
    match e {
        Expr::Template(_, es) | Expr::Seq(es) => es.iter().any(|x| w(x)),
        Expr::Tagged(t, _, es) => w(t) || es.iter().any(|x| w(x)),
        Expr::Array(items) => items.iter().flatten().any(|x| match x {
            ArgElem::Expr(e) | ArgElem::Spread(e) => w(e),
        }),
        Expr::Object(props) => props.iter().any(|p| {
            (match &p.key {
                PropKey::Computed(e) => w(e),
                _ => false,
            }) || match &p.value {
                PropValue::Value(e) | PropValue::Spread(e) | PropValue::ShorthandDefault(_, e) => w(e),
                _ => false,
            }
        }),
        Expr::Function(fd) if fd.is_arrow && into_arrows => {
            fd.params.iter().any(|p| p.default.as_ref().is_some_and(|d| w(d)))
                || match &fd.body {
                    FuncBody::Expr(e) => w(e),
                    FuncBody::Block(_) => false,
                }
        }
        Expr::Class(c) => c.superclass.as_ref().is_some_and(|s| w(s)) || c.members.iter().any(|m| matches!(&m.key, PropKey::Computed(e) if w(e))),
        Expr::Unary(_, x) | Expr::OptChain(x) | Expr::Paren(x) | Expr::Await(x) | Expr::ImportCall(x) | Expr::SuperMember(x) => w(x),
        Expr::Update { target, .. } => w(target),
        Expr::Binary(_, a, b) | Expr::Logical(_, a, b) | Expr::ImportCallOpts(a, b) => w(a) || w(b),
        Expr::Assign(_, p, v) => pat_any(p, &mut w) || w(v),
        Expr::Cond(a, b, c) => w(a) || w(b) || w(c),
        Expr::Call { callee, args, .. } => w(callee) || args.iter().any(|a| match a {
            ArgElem::Expr(e) | ArgElem::Spread(e) => w(e),
        }),
        Expr::New(c, args) => w(c) || args.iter().any(|a| match a {
            ArgElem::Expr(e) | ArgElem::Spread(e) => w(e),
        }),
        Expr::Member { obj, prop, .. } => w(obj) || w(prop),
        Expr::Dot { obj, .. } | Expr::PrivateMember { obj, .. } => w(obj),
        Expr::Yield(x, _) => x.as_ref().is_some_and(|x| w(x)),
        Expr::SuperCall(a) => a.iter().any(|a| match a {
            ArgElem::Expr(e) | ArgElem::Spread(e) => w(e),
        }),
        _ => false,
    }
}

fn pat_any(p: &Pat, w: &mut dyn FnMut(&Expr) -> bool) -> bool {
    match p {
        Pat::Ident(_) => false,
        Pat::Expr(e) => w(e),
        Pat::Array(es, r) => es.iter().flatten().any(|e| pat_any(&e.pat, w) || e.default.as_ref().is_some_and(|d| w(d))) || r.as_ref().is_some_and(|r| pat_any(r, w)),
        Pat::Object(ps, r) => ps.iter().any(|pp| pat_any(&pp.pat, w) || pp.default.as_ref().is_some_and(|d| w(d)) || matches!(&pp.key, PropKey::Computed(e) if w(e))) || r.as_ref().is_some_and(|r| pat_any(r, w)),
    }
}

fn contains_yield(e: &Expr) -> bool {
    walk_expr(e, &mut |x| matches!(x, Expr::Yield(..)), false)
}

fn contains_await(e: &Expr) -> bool {
    walk_expr(e, &mut |x| matches!(x, Expr::Await(..)), true)
}

fn contains_super_call(e: &Expr) -> bool {
    walk_expr(e, &mut |x| matches!(x, Expr::SuperCall(..)), true)
}

fn contains_arguments(e: &Expr, names: &Interner) -> bool {
    walk_expr(e, &mut |x| matches!(x, Expr::Ident(n) if &**names.get(*n) == "arguments"), true)
}

fn stmt_contains_arguments(s: &Stmt, names: &Interner) -> bool {
    match s {
        Stmt::Expr(e) | Stmt::Throw(e) => contains_arguments(e, names),
        Stmt::Var(_, decls) => decls.iter().any(|(_, i)| i.as_ref().is_some_and(|e| contains_arguments(e, names))),
        Stmt::Return(Some(e)) => contains_arguments(e, names),
        Stmt::Block(b) => b.stmts.iter().any(|x| stmt_contains_arguments(x, names)),
        Stmt::If(t, a, b) => contains_arguments(t, names) || stmt_contains_arguments(a, names) || b.as_ref().is_some_and(|b| stmt_contains_arguments(b, names)),
        _ => false,
    }
}

#[allow(dead_code)]
fn _unused() -> Vec<u8> {
    vec![]
}
