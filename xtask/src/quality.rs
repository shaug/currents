//! Public, local-runnable PR gates. Scanner output never enters diagnostics or artifacts.
use crate::checks::{cargo, checked, option, read_json, root, sha};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};
type Result<T> = std::result::Result<T, String>;
fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|e| e.to_string())
}
fn rust(gate: &str, manifest: Option<&Path>) -> Result<Value> {
    let manifest = manifest
        .map(Path::to_path_buf)
        .unwrap_or(root().join("Cargo.toml"));
    let path = manifest.to_str().ok_or("invalid manifest path")?;
    let mut args = match gate {
        "format" => vec!["fmt", "--manifest-path", path, "--all", "--", "--check"],
        "compile" => vec![
            "check",
            "--manifest-path",
            path,
            "--workspace",
            "--all-targets",
        ],
        "lints" => vec![
            "clippy",
            "--manifest-path",
            path,
            "--workspace",
            "--lib",
            "--bins",
        ],
        _ => return Err("unknown Rust gate".into()),
    };
    if gate == "lints" {
        if manifest == root().join("Cargo.toml") {
            args.extend(["--exclude", "xtask"]);
        }
        args.extend([
            "--",
            "-D",
            "warnings",
            "-D",
            "clippy::unwrap_used",
            "-D",
            "clippy::expect_used",
            "-D",
            "clippy::panic",
            "-D",
            "clippy::print_stdout",
            "-D",
            "clippy::print_stderr",
            "-D",
            "clippy::dbg_macro",
            "-D",
            "clippy::arithmetic_side_effects",
            "-D",
            "clippy::allow_attributes_without_reason",
            "-D",
            "unfulfilled_lint_expectations",
        ]);
    }
    // Fixture manifests deliberately have no dependencies. Real workspace builds stay locked.
    if manifest == root().join("Cargo.toml") && gate != "format" {
        args.insert(1, "--locked");
    }
    command_with_flags(
        &args,
        manifest.parent().ok_or("manifest has no parent")?,
        false,
    )?;
    Ok(json!({"gate":gate,"manifest":manifest}))
}
/// Runs cargo with warnings denied. Every quality step uses the same
/// `RUSTFLAGS`, so they share one dependency build.
pub(crate) fn command_with_flags(args: &[&str], cwd: &Path, docs: bool) -> Result<()> {
    let mut c = Command::new("cargo");
    c.args(args)
        .current_dir(cwd)
        .env("RUSTFLAGS", "-D warnings");
    if docs {
        c.env("RUSTDOCFLAGS", "-D warnings");
    }
    // A fixture must not acquire the parent Cargo invocation's target lock.
    if cwd != root() {
        c.env("CARGO_TARGET_DIR", cwd.join("target"));
    }
    let out = c.output().map_err(|e| format!("BLOCKED: cargo: {e}"))?;
    crate::report::record(Path::new("cargo"), args, cwd, None, &out);
    if !out.status.success() {
        return Err(format!(
            "{} failed:\n{}\n{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}
pub fn docs(manifest: Option<&Path>) -> Result<Value> {
    let manifest = manifest
        .map(Path::to_path_buf)
        .unwrap_or(root().join("Cargo.toml"));
    let path = manifest.to_str().ok_or("invalid manifest")?;
    let cwd = manifest.parent().ok_or("missing parent")?;
    for mut args in [
        vec!["doc", "--workspace", "--no-deps", "--manifest-path", path],
        vec!["test", "--workspace", "--doc", "--manifest-path", path],
    ] {
        if manifest == root().join("Cargo.toml") {
            args.insert(1, "--locked");
        }
        command_with_flags(&args, cwd, true)?;
    }
    Ok(json!({"rustdoc_warnings":"deny","doctests":"cargo test --doc"}))
}
fn walk(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for e in fs::read_dir(path).map_err(|e| e.to_string())? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.is_dir() {
            walk(&p, files)?;
        } else {
            files.push(p);
        }
    }
    Ok(())
}
fn allowlist(manifest: Option<&Path>) -> Result<Value> {
    let entries = read_json(&root().join("docs/lint-allowlist.json"))?;
    let mut files = vec![];
    if let Some(m) = manifest {
        walk(&m.parent().ok_or("missing parent")?.join("src"), &mut files)?;
    } else {
        for e in fs::read_dir(root().join("crates")).map_err(|e| e.to_string())? {
            let p = e.map_err(|e| e.to_string())?.path().join("src");
            if p.exists() {
                walk(&p, &mut files)?;
            }
        }
    }
    let approved = entries.as_array().ok_or("invalid allowlist")?;
    let mut count = 0;
    for file in files
        .into_iter()
        .filter(|p| p.extension().is_some_and(|s| s == "rs"))
    {
        let syntax =
            syn::parse_file(&read(&file)?).map_err(|_| "allowlist: invalid Rust syntax")?;
        let mut audit = LintAudit {
            approved,
            file: &file,
            function: None,
            rejected: false,
            count: 0,
        };
        syn::visit::Visit::visit_file(&mut audit, &syntax);
        if audit.rejected {
            return Err("undocumented or overly broad lint allowlist entry".into());
        }
        count += audit.count;
    }
    Ok(json!({"reviewed_scoped_attributes":count}))
}

struct LintAudit<'a> {
    approved: &'a [Value],
    file: &'a Path,
    function: Option<String>,
    rejected: bool,
    count: usize,
}
impl<'ast> syn::visit::Visit<'ast> for LintAudit<'_> {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let previous = self.function.replace(item.sig.ident.to_string());
        syn::visit::visit_item_fn(self, item);
        self.function = previous;
    }
    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let previous = self.function.replace(item.sig.ident.to_string());
        syn::visit::visit_impl_item_fn(self, item);
        self.function = previous;
    }
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        use syn::parse::Parser;
        let syn::Meta::List(list) = &attr.meta else {
            return;
        };
        let tokens = list.tokens.to_string();
        if list.path.is_ident("cfg_attr") && (tokens.contains("allow") || tokens.contains("expect"))
        {
            self.rejected = true; // Conditional exemptions are not function-scoped approvals.
        }
        if !list.path.is_ident("allow") && !list.path.is_ident("expect") {
            return;
        }
        let approved = matches!(attr.style, syn::AttrStyle::Outer)
            && self.approved.iter().any(|entry| {
                if self.file != root().join(entry["path"].as_str().unwrap_or(""))
                    || self.function.as_deref() != entry["function"].as_str()
                    || !entry["justification"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty())
                {
                    return false;
                }
                let Ok(attrs) = syn::Attribute::parse_outer
                    .parse_str(entry["attribute"].as_str().unwrap_or(""))
                else {
                    return false;
                };
                attrs.len() == 1
                    && attrs.iter().any(|expected| {
                        let syn::Meta::List(expected) = &expected.meta else {
                            return false;
                        };
                        expected.path.is_ident(if list.path.is_ident("allow") {
                            "allow"
                        } else {
                            "expect"
                        }) && expected.tokens.to_string() == tokens
                    })
            });
        if approved {
            self.count += 1;
        } else {
            self.rejected = true;
        }
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // Macro-expanded exceptions cannot carry a directly audited function scope.
        let tokens: String = mac
            .tokens
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if tokens.contains("#[allow(")
            || tokens.contains("#![allow(")
            || tokens.contains("#[expect(")
            || tokens.contains("#![expect(")
            || tokens.contains("#[cfg_attr(")
                && (tokens.contains("allow(") || tokens.contains("expect("))
        {
            self.rejected = true;
        }
        syn::visit::visit_macro(self, mac);
    }
}

/// The reviewed list of test functions that start a nested cargo build.
const NESTED_CARGO: &str = "docs/nested-cargo-tests.json";

/// What the gate says when a test starts cargo without an entry.
const UNLISTED_CARGO: &str = "A nested cargo build competes for the shared target \
directory and slows every test running beside it. Test the code directly, or add an \
entry with a reason to docs/nested-cargo-tests.json; the maintainer reviews every change \
to that file. See AGENTS.md.";

/// Names every function in one file that calls `Command::new("cargo")` or
/// `Command::new(env!("CARGO"))`, directly or through other functions in the
/// same file.
fn starts_cargo(syntax: &syn::File) -> BTreeSet<String> {
    let mut calls = CargoCalls::default();
    syn::visit::Visit::visit_file(&mut calls, syntax);
    let CargoCalls {
        mut found, callees, ..
    } = calls;
    loop {
        let reached: Vec<_> = callees
            .iter()
            .filter(|(caller, called)| {
                !found.contains(*caller) && called.iter().any(|c| found.contains(c))
            })
            .map(|(caller, _)| caller.clone())
            .collect();
        if reached.is_empty() {
            return found;
        }
        found.extend(reached);
    }
}

#[derive(Default)]
struct CargoCalls {
    function: Option<String>,
    found: BTreeSet<String>,
    /// Each function's calls by last name: `helper(...)`, `Fixture::build(...)`
    /// and `fixture.build()` record `helper` and `build`. A call to an unrelated
    /// function or method with the same name also counts, so the gate asks for
    /// an entry rather than missing one.
    callees: BTreeMap<String, BTreeSet<String>>,
}
impl<'ast> syn::visit::Visit<'ast> for CargoCalls {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        let previous = self.function.replace(item.sig.ident.to_string());
        syn::visit::visit_item_fn(self, item);
        self.function = previous;
    }
    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let previous = self.function.replace(item.sig.ident.to_string());
        syn::visit::visit_impl_item_fn(self, item);
        self.function = previous;
    }
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let is_command_new = matches!(&*call.func, syn::Expr::Path(path)
            if path.path.segments.iter().rev().take(2).map(|s| s.ident.to_string())
                .eq(["new", "Command"]));
        let is_cargo = match call.args.first() {
            Some(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(program),
                ..
            })) => program.value() == "cargo",
            Some(syn::Expr::Macro(mac)) => {
                mac.mac.path.is_ident("env") && mac.mac.tokens.to_string() == "\"CARGO\""
            }
            _ => false,
        };
        let function = self.function.clone().unwrap_or_else(|| "<module>".into());
        if is_command_new && is_cargo {
            self.found.insert(function);
        } else if let syn::Expr::Path(path) = &*call.func
            && let Some(name) = path.path.segments.last()
        {
            self.callees
                .entry(function)
                .or_default()
                .insert(name.ident.to_string());
        }
        syn::visit::visit_expr_call(self, call);
    }
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let function = self.function.clone().unwrap_or_else(|| "<module>".into());
        self.callees
            .entry(function)
            .or_default()
            .insert(call.method.to_string());
        syn::visit::visit_expr_method_call(self, call);
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // syn leaves macro bodies unparsed; calls inside `assert!(...)`,
        // `vec![...]` and similar macros are comma-separated expressions.
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(args) = mac.parse_body_with(parser) {
            for arg in &args {
                syn::visit::Visit::visit_expr(self, arg);
            }
        }
    }
}

/// Every workspace test function that starts cargo must have a reviewed entry
/// in `docs/nested-cargo-tests.json`, and every entry must still start cargo.
fn nested_cargo() -> Result<Value> {
    let entries = read_json(&root().join(NESTED_CARGO))?;
    let mut listed = BTreeSet::new();
    for entry in entries
        .as_array()
        .ok_or_else(|| format!("{NESTED_CARGO} must be a list"))?
    {
        let (Some(path), Some(function)) = (entry["path"].as_str(), entry["function"].as_str())
        else {
            return Err(format!(
                "{NESTED_CARGO}: every entry needs a path and a function"
            ));
        };
        if entry["reason"]
            .as_str()
            .is_none_or(|reason| reason.trim().is_empty())
        {
            return Err(format!("{NESTED_CARGO}: {path} {function} needs a reason"));
        }
        if !listed.insert((path.to_owned(), function.to_owned())) {
            return Err(format!("{NESTED_CARGO}: {path} {function} is listed twice"));
        }
    }
    let mut files = vec![];
    for e in fs::read_dir(root().join("crates")).map_err(|e| e.to_string())? {
        let crate_dir = e.map_err(|e| e.to_string())?.path();
        for part in ["src", "tests"] {
            if crate_dir.join(part).exists() {
                walk(&crate_dir.join(part), &mut files)?;
            }
        }
    }
    let mut found = BTreeSet::new();
    for file in files
        .into_iter()
        .filter(|p| p.extension().is_some_and(|s| s == "rs"))
    {
        let relative = file
            .strip_prefix(root())
            .map_err(|e| e.to_string())?
            .to_str()
            .ok_or("non-UTF-8 source path")?
            .to_owned();
        let syntax = syn::parse_file(&read(&file)?)
            .map_err(|_| format!("nested cargo: invalid Rust syntax in {relative}"))?;
        found.extend(
            starts_cargo(&syntax)
                .into_iter()
                .map(|function| (relative.clone(), function)),
        );
    }
    let line = |(path, function): &(String, String)| format!("{path} {function}");
    let unlisted: Vec<_> = found.difference(&listed).map(line).collect();
    if !unlisted.is_empty() {
        return Err(format!(
            "These functions start cargo without an entry in {NESTED_CARGO}:\n  {}\n{UNLISTED_CARGO}",
            unlisted.join("\n  ")
        ));
    }
    let stale: Vec<_> = listed.difference(&found).map(line).collect();
    if !stale.is_empty() {
        return Err(format!(
            "{NESTED_CARGO} lists functions that no longer start cargo; remove them:\n  {}",
            stale.join("\n  ")
        ));
    }
    Ok(json!({"reviewed_nested_cargo_functions": found.len()}))
}

/// Path prefixes that production code may not name: network and
/// process-spawning APIs. `std::process::exit` and `std::process::id` stay
/// allowed.
const OUTBOUND: [&[&str]; 4] = [
    &["std", "net"],
    &["tokio", "net"],
    &["tokio", "process"],
    &["std", "process", "Command"],
];

/// Every path one file's production code names, and the full path each
/// `use` alias stands for. Items under `#[cfg(test)]` are test code.
#[derive(Default)]
struct NamedPaths {
    /// Paths in `use` items, expressions, types and macro arguments.
    paths: Vec<Vec<String>>,
    aliases: BTreeMap<String, Vec<String>>,
    /// The paths of `use path::*` items.
    globs: Vec<Vec<String>>,
    /// The `#[cfg(test)] mod name;` modules whose files hold only test code.
    test_modules: Vec<String>,
}
/// Whether `attrs` holds `#[cfg(test)]`.
fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && matches!(&attr.meta, syn::Meta::List(list) if list.tokens.to_string() == "test")
    })
}
impl NamedPaths {
    fn tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.tree(prefix, &path.tree);
                prefix.pop();
            }
            syn::UseTree::Name(name) => self.alias(prefix, &name.ident, &name.ident),
            syn::UseTree::Rename(rename) => self.alias(prefix, &rename.ident, &rename.rename),
            syn::UseTree::Glob(_) => self.globs.push(prefix.clone()),
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.tree(prefix, tree);
                }
            }
        }
    }
    fn alias(&mut self, prefix: &[String], ident: &syn::Ident, alias: &syn::Ident) {
        let mut path = prefix.to_vec();
        if ident != "self" {
            path.push(ident.to_string());
        }
        // `use std::process::{self}` brings in `process`.
        let name = if alias == "self" {
            path.last().cloned()
        } else {
            Some(alias.to_string())
        };
        if let Some(name) = name {
            self.aliases.insert(name, path.clone());
        }
        self.paths.push(path);
    }
    /// The first named path that `OUTBOUND` forbids, with a leading `use`
    /// alias expanded. A glob is forbidden when it could name a forbidden
    /// path, such as `use std::process::*`.
    fn outbound(&self) -> Option<String> {
        let starts = |path: &[String], prefix: &[&str]| {
            path.len() >= prefix.len() && path.iter().zip(prefix).all(|(a, b)| a == b)
        };
        let named = self.paths.iter().find_map(|path| {
            let full = match path.split_first() {
                Some((first, rest)) if self.aliases.contains_key(first) => {
                    [self.aliases[first].as_slice(), rest].concat()
                }
                _ => path.clone(),
            };
            (OUTBOUND.iter())
                .any(|prefix| starts(&full, prefix))
                .then(|| full.join("::"))
        });
        named.or_else(|| {
            self.globs.iter().find_map(|glob| {
                let under = |prefix: &&[&str]| {
                    prefix.len() > glob.len() && glob.iter().zip(prefix.iter()).all(|(a, b)| a == b)
                };
                (OUTBOUND
                    .iter()
                    .any(|prefix| starts(glob, prefix) || under(prefix)))
                .then(|| format!("{}::*", glob.join("::")))
            })
        })
    }
}
impl<'ast> syn::visit::Visit<'ast> for NamedPaths {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if !test_only(&item.attrs) {
            self.tree(&mut vec![], &item.tree);
        }
    }
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !test_only(&item.attrs) {
            syn::visit::visit_item_mod(self, item);
        } else if item.content.is_none() {
            self.test_modules.push(item.ident.to_string());
        }
    }
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if !test_only(&item.attrs) {
            syn::visit::visit_item_fn(self, item);
        }
    }
    fn visit_path(&mut self, path: &'ast syn::Path) {
        (self.paths).push(path.segments.iter().map(|s| s.ident.to_string()).collect());
        syn::visit::visit_path(self, path);
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // syn leaves macro bodies unparsed; most hold comma-separated expressions.
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(args) = mac.parse_body_with(parser) {
            for arg in &args {
                syn::visit::Visit::visit_expr(self, arg);
            }
        }
        syn::visit::visit_macro(self, mac);
    }
}

/// The paths `text`, the source of `file`, names.
fn named_paths(file: &str, text: &str) -> Result<NamedPaths> {
    let syntax =
        syn::parse_file(text).map_err(|_| format!("outbound: invalid Rust syntax in {file}"))?;
    let mut named = NamedPaths::default();
    syn::visit::Visit::visit_file(&mut named, &syntax);
    Ok(named)
}

/// Refuses `named`, the paths the production code of `file` names, when one
/// starts with a path `OUTBOUND` forbids.
fn refuse_outbound(file: &str, named: &NamedPaths) -> Result<()> {
    match named.outbound() {
        Some(path) => Err(format!(
            "outbound: {file} names {path}; production code may not open a network connection or start a process"
        )),
        None => Ok(()),
    }
}

/// Every `.rs` file under `crates/*/src`, apart from the files of
/// `#[cfg(test)]` modules, must name no network or process-spawning API.
fn outbound() -> Result<Value> {
    let mut files = vec![];
    for e in fs::read_dir(root().join("crates")).map_err(|e| e.to_string())? {
        let source = e.map_err(|e| e.to_string())?.path().join("src");
        if source.exists() {
            walk(&source, &mut files)?;
        }
    }
    let mut sources = BTreeMap::new();
    let mut tests = vec![];
    for file in files
        .into_iter()
        .filter(|p| p.extension().is_some_and(|s| s == "rs"))
    {
        let relative = file.strip_prefix(root()).map_err(|e| e.to_string())?;
        let relative = relative.display().to_string();
        let named = named_paths(&relative, &read(&file)?)?;
        // `lib.rs`, `main.rs` and `mod.rs` hold their modules beside them;
        // any other file holds them in the directory of its own name.
        let directory = match file.file_stem().and_then(|s| s.to_str()) {
            Some("lib" | "main" | "mod") | None => file.parent().map(Path::to_path_buf),
            Some(stem) => file.parent().map(|parent| parent.join(stem)),
        }
        .ok_or("outbound: a source file has no directory")?;
        for module in &named.test_modules {
            tests.push(directory.join(format!("{module}.rs")));
            tests.push(directory.join(module));
        }
        sources.insert(file, (relative, named));
    }
    let mut checked = 0;
    for (file, (relative, named)) in &sources {
        if tests.iter().any(|test| file.starts_with(test)) {
            continue;
        }
        refuse_outbound(relative, named)?;
        checked += 1;
    }
    Ok(json!({"outbound_checked_files": checked}))
}

/// How many bare refusal checks each listed file under `crates/` may hold.
const BARE_REFUSALS: &str = "docs/bare-refusals.json";

/// Counts the `assert!` calls whose first argument ends in `.is_err()`,
/// wherever they appear, including inside other macros.
#[derive(Default)]
struct BareRefusals(u64);
impl BareRefusals {
    /// Counts one macro body. A body of comma-separated expressions, such as
    /// an `assert!` or `vec!` body, is parsed; any other body, such as a
    /// `proptest!` block, is scanned token by token for macro calls.
    fn body(&mut self, assert: bool, body: syn::buffer::Cursor) {
        use syn::parse::Parser;
        let parser = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        let Ok(args) = parser.parse2(body.token_stream()) else {
            self.scan(body);
            return;
        };
        if assert
            && matches!(args.first(), Some(syn::Expr::MethodCall(call))
                if call.method == "is_err" && call.args.is_empty())
        {
            self.0 += 1;
        }
        for arg in &args {
            syn::visit::Visit::visit_expr(self, arg);
        }
    }
    /// Counts every `name!(…)` call among `cursor`'s tokens, at any depth.
    fn scan(&mut self, mut cursor: syn::buffer::Cursor) {
        while !cursor.eof() {
            if let Some((name, after)) = cursor.ident()
                && let Some((_, after)) = after.punct().filter(|(p, _)| p.as_char() == '!')
                && let Some((inside, _, _, next)) = after.any_group()
            {
                self.body(name == "assert", inside);
                cursor = next;
            } else if let Some((inside, _, _, next)) = cursor.any_group() {
                self.scan(inside);
                cursor = next;
            } else if let Some((_, next)) = cursor.token_tree() {
                cursor = next;
            } else {
                break;
            }
        }
    }
}
impl<'ast> syn::visit::Visit<'ast> for BareRefusals {
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let assert = mac
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "assert");
        self.body(
            assert,
            syn::buffer::TokenBuffer::new2(mac.tokens.clone()).begin(),
        );
    }
}

/// Every `.rs` file under `root`'s `crates/` must hold as many bare
/// `assert!(… .is_err())` refusal checks as `docs/bare-refusals.json` lists
/// for it, and a file the list omits must hold none. Such a check passes on a
/// refusal from the wrong rule, so a count may only fall.
fn bare_refusals(root: &Path) -> Result<Value> {
    let entries = read_json(&root.join(BARE_REFUSALS))?;
    let entries = entries
        .as_object()
        .ok_or_else(|| format!("{BARE_REFUSALS} must map paths to counts"))?;
    let mut listed = BTreeMap::new();
    let mut stale = vec![];
    for (path, count) in entries {
        let count = count
            .as_u64()
            .ok_or_else(|| format!("{BARE_REFUSALS}: {path} needs a count"))?;
        if count == 0 {
            stale.push(format!("{path}: listed with 0"));
        } else if !root.join(path).is_file() {
            stale.push(format!("{path}: no such file"));
        } else {
            listed.insert(path.clone(), count);
        }
    }
    let mut files = vec![];
    walk(&root.join("crates"), &mut files)?;
    let mut found = BTreeMap::new();
    for file in files
        .into_iter()
        .filter(|p| p.extension().is_some_and(|s| s == "rs"))
    {
        let relative = file
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_str()
            .ok_or("non-UTF-8 source path")?
            .to_owned();
        let syntax = syn::parse_file(&read(&file)?)
            .map_err(|_| format!("bare refusals: invalid Rust syntax in {relative}"))?;
        let mut counter = BareRefusals::default();
        syn::visit::Visit::visit_file(&mut counter, &syntax);
        if counter.0 > 0 {
            found.insert(relative, counter.0);
        }
    }
    let (mut more, mut fewer) = (vec![], vec![]);
    for path in found.keys().chain(listed.keys()).collect::<BTreeSet<_>>() {
        let (count, limit) = (found.get(path), listed.get(path));
        let line = format!(
            "{path}: found {}, listed {}",
            count.unwrap_or(&0),
            limit.unwrap_or(&0)
        );
        match count.cmp(&limit) {
            std::cmp::Ordering::Greater => more.push(line),
            std::cmp::Ordering::Less => fewer.push(line),
            std::cmp::Ordering::Equal => {}
        }
    }
    let mut failures = vec![];
    if !more.is_empty() {
        failures.push(format!(
            "These files hold more bare `assert!(… .is_err())` checks than {BARE_REFUSALS} lists:\n  {}\nA bare check passes on a refusal from the wrong rule. Assert the refusal with `refuses(result, \"field.path\")`; see AGENTS.md.",
            more.join("\n  ")
        ));
    }
    if !fewer.is_empty() {
        failures.push(format!(
            "These files hold fewer bare `assert!(… .is_err())` checks than {BARE_REFUSALS} lists:\n  {}\nLower or remove their entries.",
            fewer.join("\n  ")
        ));
    }
    if !stale.is_empty() {
        failures.push(format!(
            "{BARE_REFUSALS} has entries to remove:\n  {}",
            stale.join("\n  ")
        ));
    }
    if !failures.is_empty() {
        return Err(failures.join("\n"));
    }
    Ok(json!({"bare_refusals": found.values().sum::<u64>()}))
}

fn schema(path: Option<&Path>) -> Result<Value> {
    let generated = cargo(&[
        "run",
        "--locked",
        "--quiet",
        "-p",
        "currents-protocol",
        "--example",
        "contracts",
    ])?;
    let path = path
        .map(Path::to_path_buf)
        .unwrap_or(root().join("schemas/v1/contracts.json"));
    if generated != read(&path)? {
        return Err(
            "schema drift: regenerate the C02 contract schema and review compatibility".into(),
        );
    }
    Ok(json!({"schema":path}))
}
/// The contract fixtures, which `generate.py` in this directory writes from
/// the C02 schema.
const FIXTURES: &str = "fixtures/contracts/v1";

/// The files under `dir`, by path relative to it, with their bytes.
fn tree(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = vec![];
    walk(dir, &mut files)?;
    files
        .into_iter()
        .map(|path| {
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let relative = path.strip_prefix(dir).map_err(|e| e.to_string())?;
            Ok((relative.to_path_buf(), bytes))
        })
        .collect()
}

/// Copies the fixture generator's inputs and outputs under `from` to the
/// same paths under `to`.
fn copy_fixtures(from: &Path, to: &Path) -> Result<()> {
    for dir in [FIXTURES, "schemas/v1"] {
        for (path, bytes) in tree(&from.join(dir))? {
            let path = to.join(dir).join(path);
            fs::create_dir_all(path.parent().ok_or("fixture without parent")?)
                .map_err(|e| e.to_string())?;
            fs::write(path, bytes).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn python(script: &Path, cwd: &Path) -> Result<String> {
    let script = script.to_str().ok_or("invalid script path")?;
    // `-B` keeps the run from writing `__pycache__` beside the scripts.
    checked(Path::new("python3"), &["-B", script], cwd, None)
}

/// Runs the fixture generator on a copy of its inputs under `root`, and fails
/// unless it writes exactly the fixtures `root` holds.
fn fixture_drift(root: &Path) -> Result<Value> {
    let copy = std::env::temp_dir().join(format!(
        "currents-fixtures-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let run = || {
        copy_fixtures(root, &copy)?;
        python(&copy.join(FIXTURES).join("generate.py"), &copy)?;
        Ok::<_, String>((tree(&root.join(FIXTURES))?, tree(&copy.join(FIXTURES))?))
    };
    let result = run();
    let _ = fs::remove_dir_all(&copy);
    let (committed, generated) = result?;
    let changed: BTreeSet<_> = committed
        .keys()
        .chain(generated.keys())
        .filter(|path| committed.get(*path) != generated.get(*path))
        .map(|path| path.display().to_string())
        .collect();
    if !changed.is_empty() {
        return Err(format!(
            "fixture drift: run python3 {FIXTURES}/generate.py and review {}",
            changed.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(json!({"fixtures":FIXTURES,"files":committed.len()}))
}

/// Text that marks private material and must not appear in public docs.
const PRIVATE_MARKERS: [&str; 5] = [
    "/Users/",
    "chatgpt.com/c/",
    "Sentinel_",
    "currents-design-plan-2026",
    "/tmp/",
];
/// GitHub links to this repository's main branch, which must name a file
/// that exists.
const MAIN_BLOB: &str = "https://github.com/shaug/currents/blob/main/";
/// The anchor a Markdown heading gets: lowercase, punctuation dropped,
/// spaces turned into hyphens.
fn heading_anchor(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}
/// The destinations of the inline links `[text](destination)` in `text`.
fn link_destinations(text: &str) -> Vec<&str> {
    let mut found = vec![];
    let mut rest = text;
    while let Some(start) = rest.find("](") {
        let after = &rest[start + 2..];
        match after.find(')') {
            Some(0) => rest = &after[1..],
            Some(end) => {
                found.push(&after[..end]);
                rest = &after[end + 1..];
            }
            None => break,
        }
    }
    found
}
/// Checks README.md and every Markdown file under `docs/`: no private
/// markers, every local link names a file that exists, every anchor names a
/// heading or an `id` in its target, and every link to this repository's
/// main branch names a file that exists.
fn doc_links(root: &Path) -> Result<Value> {
    let mut files = vec![];
    walk(&root.join("docs"), &mut files)?;
    files.retain(|path| path.extension().is_some_and(|ext| ext == "md"));
    files.push(root.join("README.md"));
    files.sort();
    let mut errors = vec![];
    let mut links = 0;
    for file in &files {
        let name = file.strip_prefix(root).unwrap_or(file).display();
        let text = read(file)?;
        for marker in PRIVATE_MARKERS {
            if text.contains(marker) {
                errors.push(format!("private material marker {marker} in {name}"));
            }
        }
        for destination in link_destinations(&text) {
            links += 1;
            if let Some(path) = destination.strip_prefix(MAIN_BLOB) {
                let path = path.split('#').next().unwrap_or(path);
                if !root.join(path).exists() {
                    errors.push(format!("broken main-branch link {name} -> {destination}"));
                }
                continue;
            }
            if destination.starts_with("http://") || destination.starts_with("https://") {
                continue;
            }
            let (path, anchor) = destination.split_once('#').unwrap_or((destination, ""));
            let target = if path.is_empty() {
                file.clone()
            } else {
                file.parent().unwrap_or(root).join(path)
            };
            if !target.exists() {
                errors.push(format!("broken local link {name} -> {destination}"));
                continue;
            }
            if anchor.is_empty() {
                continue;
            }
            let content = read(&target)?;
            let id = format!("id=\"{anchor}\"");
            let heading = content.lines().any(|line| {
                let hashes = line.len() - line.trim_start_matches('#').len();
                hashes > 0
                    && line[hashes..]
                        .strip_prefix(' ')
                        .is_some_and(|heading| heading_anchor(heading) == anchor)
            });
            if !content.contains(&id) && !heading {
                errors.push(format!("broken anchor {name} -> {destination}"));
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok(json!({"files":files.len(),"links":links}))
}
/// The generated files that a script writes: the contract fixtures.
fn generators() -> Result<Value> {
    let fixtures = fixture_drift(&root())?;
    Ok(json!({"fixtures":fixtures}))
}
fn generated() -> Result<Value> {
    // C34/C07 own the first generated header/migration. Do not silently approve newly added files.
    let mut found = vec![];
    for dir in ["include", "migrations"] {
        let p = root().join(dir);
        if p.exists() {
            walk(&p, &mut found)?;
        }
    }
    if found.iter().any(|path| *path != root().join(HEADER)) {
        return Err("BLOCKED: header/migration files require their owning ticket to register a reproducible drift command".into());
    }
    let header = fs::read(root().join(HEADER)).map_err(|e| format!("{HEADER}: {e}"))?;
    header_drift(&header)?;
    let migration = root().join("crates/currents-storage/migrations/0001_authority.sql");
    let verification = cargo(&[
        "test",
        "--locked",
        "-p",
        "currents-storage",
        "--test",
        "authority",
        "duplicate_bytes",
        "--",
        "--exact",
    ])?;
    if !verification.contains("1 passed; 0 failed; 0 ignored") {
        return Err("authority schema attestation did not execute".into());
    }
    let schema_verification = cargo(&[
        "test",
        "--locked",
        "-p",
        "currents-storage",
        "--lib",
        "schema::tests::",
    ])?;
    for name in [
        "reviewed_inventory_matches_opened_schema",
        "history_commit_queries_search_by_commit",
        "history_record_ids_search_by_id",
    ] {
        if !schema_verification.contains(&format!("test schema::tests::{name} ... ok")) {
            return Err(format!("schema evidence assertion did not execute: {name}"));
        }
    }
    if !schema_verification.contains("3 passed; 0 failed; 0 ignored") {
        return Err("schema evidence assertions did not all pass".into());
    }
    Ok(json!({
        "header_migration": "The C14 header matches cbindgen's output byte for byte; CUR008 migration is bound by exact opened schema attestation and the reviewed inventory.",
        "header_sha256": sha(&header),
        "authority_migration_sha256": sha(&fs::read(&migration).map_err(|e| e.to_string())?),
        "attestation_test_output_sha256": sha(verification.as_bytes()),
        "schema_inventory_sha256": sha(&fs::read(root().join("fixtures/storage/schema-v1.json")).map_err(|e| e.to_string())?),
        "schema_evidence_test_output_sha256": sha(schema_verification.as_bytes()),
    }))
}
/// The C14 header, which `cargo xtask generate header` writes.
pub(crate) const HEADER: &str = "include/currents.h";

/// The C14 header cbindgen generates from currents-ffi's source. It reads
/// the source files alone and starts no cargo.
pub(crate) fn header() -> Result<Vec<u8>> {
    let mut config = cbindgen::Config {
        language: cbindgen::Language::C,
        include_guard: Some("CURRENTS_H".into()),
        autogen_warning: Some(
            "/* Generated by `cargo xtask generate header` from crates/currents-ffi. Do not edit. */"
                .into(),
        ),
        usize_is_size_t: true,
        ..Default::default()
    };
    config.export.prefix = Some("Currents".into());
    config.enumeration.prefix_with_name = true;
    let mut out = vec![];
    cbindgen::Builder::new()
        .with_config(config)
        .with_src(root().join("crates/currents-ffi/src/lib.rs"))
        .generate()
        .map_err(|e| format!("cbindgen: {e}"))?
        .write(&mut out);
    Ok(out)
}

/// Fails unless `committed` is the header cbindgen generates now.
fn header_drift(committed: &[u8]) -> Result<()> {
    if committed != header()?.as_slice() {
        return Err(format!(
            "{HEADER} differs from the header cbindgen generates; run `cargo xtask generate header` and commit it"
        ));
    }
    Ok(())
}

fn tool(name: &str, version: &str, arg: &str) -> Result<PathBuf> {
    let path = std::env::var_os("CURRENTS_TOOLS_BIN")
        .map(PathBuf::from)
        .map(|p| p.join(name))
        .unwrap_or_else(|| PathBuf::from(name));
    let output = checked(&path, &[arg], &root(), None)?;
    if !output.contains(version) {
        return Err(format!("BLOCKED: {name} must be pinned {version}"));
    }
    Ok(path)
}
/// The workflow gate for `path`, or for every file in `.github/workflows`.
fn workflow(path: Option<&Path>) -> Result<Value> {
    let paths = match path {
        Some(p) => vec![p.to_path_buf()],
        None => workflow_files(&root().join(".github/workflows"))?,
    };
    let lock = read_json(&root().join("tools/versions.lock.json"))?;
    let mut workflows = vec![];
    for p in paths {
        let mut evidence = check_workflow(&p, &read(&p)?, &lock)?;
        let bin = tool("actionlint", "1.7.12", "--version")?;
        checked(
            &bin,
            &["-shellcheck=", p.to_str().ok_or("invalid workflow path")?],
            &root(),
            None,
        )
        .map_err(|e| format!("workflow security: {e}"))?;
        evidence["actionlint"] = "1.7.12".into();
        let _ = writeln!(std::io::stderr().lock(), "workflow {} checked", p.display());
        workflows.push(evidence);
    }
    Ok(json!({ "workflows": workflows }))
}
/// Every entry in `dir`, sorted. A name that does not end in `.yml` fails the gate.
fn workflow_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = vec![];
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if !path.to_string_lossy().ends_with(".yml") {
            return Err(format!(
                "workflow security: {} does not end in .yml",
                path.display()
            ));
        }
        paths.push(path);
    }
    paths.sort();
    Ok(paths)
}
/// The workflow rules for one file. Its file name picks the per-file rules:
/// only `ci.yml` needs the gate jobs, and only `native-supplemental.yml` may
/// upload artifacts. Runs no tool.
fn check_workflow(path: &Path, text: &str, lock: &Value) -> Result<Value> {
    let v:Value=serde_json::from_str(text).map_err(|_|"workflow security: workflows use the JSON subset of YAML for unambiguous policy parsing")?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let bad = || {
        format!(
            "workflow security: untrusted trigger, permission, secret, action or artifact upload in {}",
            path.display()
        )
    };
    if v["permissions"] != json!({"contents":"read"})
        || text.contains("secrets.")
        || text.contains("secrets[")
        || text.contains("github.token")
    {
        return Err(bad());
    }
    let events = v["on"].as_object().ok_or_else(bad)?;
    if events
        .keys()
        .any(|k| !matches!(k.as_str(), "pull_request" | "push" | "workflow_dispatch"))
        || !events.contains_key("pull_request")
    {
        return Err(bad());
    }
    let jobs = v["jobs"].as_object().ok_or_else(bad)?;
    if name == "ci.yml" {
        for job in ["quality", "core", "msrv", "docs", "privacy", "doubleentry"] {
            if !jobs.contains_key(job) {
                return Err(bad());
            }
        }
    }
    let pins = lock["actions"].as_array().ok_or_else(bad)?;
    let mut uploads = false;
    for job in jobs.values() {
        if !job["permissions"].is_null()
            || !job["uses"].is_null()
            || !job["container"].is_null()
            || !job["services"].is_null()
        {
            return Err(bad());
        }
        let steps = job["steps"].as_array().ok_or_else(bad)?;
        let mut checkout = false;
        for step in steps {
            if let Some(action) = step["uses"].as_str() {
                let approved = pins.iter().any(|p| p["uses"].as_str() == Some(action));
                // Besides checkout, only the cache that stores the CUR-005 job's
                // pass marker, keyed by that suite's inputs, and the native
                // workflow's report upload.
                let cache = action.starts_with("actions/cache/restore@")
                    || action.starts_with("actions/cache/save@");
                let upload = action.starts_with("actions/upload-artifact@")
                    && name == "native-supplemental.yml";
                let is_checkout = action.starts_with("actions/checkout@");
                if !approved || !(cache || upload || is_checkout) {
                    return Err(bad());
                }
                if is_checkout {
                    if step["with"]["persist-credentials"] != false {
                        return Err(bad());
                    }
                    checkout = true;
                }
                uploads |= upload;
            }
        }
        if !checkout {
            return Err(bad());
        }
    }
    Ok(json!({"workflow": path, "credentials": false, "uploads": uploads}))
}
pub fn privacy(source: &Path) -> Result<Value> {
    let bin = tool("gitleaks", "8.30.1", "version")?;
    let config = root().join(".gitleaks.toml");
    let args = [
        "dir",
        "--no-banner",
        "--redact=100",
        "--config",
        config.to_str().ok_or("config path")?,
    ];
    let snapshot = if source == root() {
        let list = Command::new("git")
            .args([
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ])
            .current_dir(source)
            .output()
            .map_err(|_| "BLOCKED: privacy inventory unavailable")?;
        if !list.status.success() {
            return Err("BLOCKED: privacy inventory failed".into());
        }
        let staging = std::env::temp_dir().join(format!(
            "currents-privacy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir(&staging).map_err(|_| "BLOCKED: privacy snapshot unavailable")?;
        for name in list.stdout.split(|b| *b == 0).filter(|b| !b.is_empty()) {
            let name = std::str::from_utf8(name).map_err(|_| "BLOCKED: non-UTF8 source path")?;
            let input = source.join(name);
            if !input.exists() {
                continue;
            }
            if input
                .symlink_metadata()
                .map_err(|_| "BLOCKED: source metadata unavailable")?
                .file_type()
                .is_symlink()
            {
                return Err("BLOCKED: privacy snapshot refuses symlinks".into());
            }
            let output = staging.join(name);
            fs::create_dir_all(output.parent().ok_or("missing snapshot parent")?)
                .map_err(|_| "BLOCKED: privacy snapshot unavailable")?;
            fs::copy(&input, &output).map_err(|_| "BLOCKED: privacy snapshot unavailable")?;
        }
        Some(staging)
    } else {
        None
    };
    let outcome = Command::new(&bin)
        .args(args)
        .arg(snapshot.as_deref().unwrap_or(source))
        .output();
    if let Some(snapshot) = snapshot {
        fs::remove_dir_all(snapshot).map_err(|_| "BLOCKED: privacy snapshot cleanup failed")?;
    }
    let out = outcome.map_err(|_| "BLOCKED: gitleaks unavailable")?;
    // Never retain scanner stdout/stderr, including paths, matches or raw failure artifacts.
    if !out.status.success() {
        return Err(
            "privacy scan failed; details redacted (scanner failure or secret detected)".into(),
        );
    }
    Ok(json!({"scanner":"gitleaks 8.30.1","redaction":"100%","raw_artifacts":false}))
}
fn dependencies() -> Result<Value> {
    let metadata = cargo(&[
        "metadata",
        "--locked",
        "--offline",
        "--no-deps",
        "--format-version",
        "1",
    ])?;
    let metadata: Value = serde_json::from_str(&metadata).map_err(|e| e.to_string())?;
    let problems = unused_dependencies(&metadata, &read(&root().join("Cargo.toml"))?, SOURCELESS)?;
    if !problems.is_empty() {
        return Err(format!(
            "unused dependencies:\n  {}\n{UNUSED_DEPENDENCY}",
            problems.join("\n  ")
        ));
    }
    let bin = tool("cargo-deny", "0.20.2", "--version")?;
    checked(&bin, &["--locked", "check"], &root(), None)?;
    Ok(json!({"cargo_deny":"0.20.2","policy":"deny.toml","unused_dependencies":0}))
}

/// Dependencies that no Rust file in their crate names, as (crate, dependency,
/// reason). Each one stays for its effect on the build.
const SOURCELESS: &[(&str, &str, &str)] = &[
    (
        "currents-cipher",
        "libsqlite3-sys",
        "Turns on the bundled SQLCipher build of the SQLite library that SQLx links.",
    ),
    (
        "currents-domain",
        "currents-cipher",
        "The currents-accounting dev-dependency pulls in libsqlite3-sys through SQLx, and \
         that build fails without the SQLCipher feature that currents-cipher turns on.",
    ),
    (
        "currents-service",
        "serde_json_canonicalizer",
        "The route tests include currents-domain's support/admission.rs, which digests each \
         test commit's canonical bytes with it.",
    ),
    (
        "currents-ffi",
        "currents-types",
        "The key ID test includes currents-domain's support/refusal.rs, which names the \
         error types it checks.",
    ),
    (
        "currents-verify",
        "uuid",
        "The command-line tests include currents-storage's support/closure.rs, which \
         builds its fixture IDs with it.",
    ),
];

/// What the gate says when a dependency has no use.
const UNUSED_DEPENDENCY: &str = "Remove each unused dependency, and move one that only \
tests, examples or benchmarks use to [dev-dependencies]. The ticket that needs a \
dependency adds it. A dependency that stays only for its effect on the build needs an \
entry with its reason in SOURCELESS in xtask/src/quality.rs.";

/// Finds dependencies with no use. A normal or build dependency needs a use in
/// its crate's `src/` or `build.rs`, a dev-dependency needs a use anywhere in
/// its crate, and a `[workspace.dependencies]` entry needs a crate that
/// declares it. `metadata` is `cargo metadata --no-deps` output and `manifest`
/// is the root manifest's text. Stale `sourceless` entries are reported too.
fn unused_dependencies(
    metadata: &Value,
    manifest: &str,
    sourceless: &[(&str, &str, &str)],
) -> Result<Vec<String>> {
    let mut problems = vec![];
    let mut declared = BTreeSet::new();
    let mut excused = BTreeSet::new();
    for package in metadata["packages"]
        .as_array()
        .ok_or("missing Cargo packages")?
    {
        let name = package["name"].as_str().ok_or("missing package name")?;
        let dir = Path::new(
            package["manifest_path"]
                .as_str()
                .ok_or("missing manifest path")?,
        )
        .parent()
        .ok_or("manifest has no parent")?;
        let (mut shipped, mut anywhere) = (BTreeSet::new(), BTreeSet::new());
        let mut files = vec![];
        walk(dir, &mut files)?;
        for file in files
            .iter()
            .filter(|p| p.extension().is_some_and(|s| s == "rs"))
        {
            let roots = path_roots(&read(file)?)
                .map_err(|e| format!("unused dependencies: {}: {e}", file.display()))?;
            if file.starts_with(dir.join("src")) || *file == dir.join("build.rs") {
                shipped.extend(roots.iter().cloned());
            }
            anywhere.extend(roots);
        }
        // Code names a dependency by its manifest key, with `-` written as `_`.
        let mut kinds: BTreeMap<String, (&str, BTreeSet<&str>)> = BTreeMap::new();
        for dep in package["dependencies"]
            .as_array()
            .ok_or("missing dependencies")?
        {
            let dependency = dep["name"].as_str().ok_or("missing dependency name")?;
            declared.insert(dependency);
            let key = dep["rename"]
                .as_str()
                .unwrap_or(dependency)
                .replace('-', "_");
            let entry = kinds.entry(key).or_insert((dependency, BTreeSet::new()));
            entry.1.insert(dep["kind"].as_str().unwrap_or("normal"));
        }
        for (key, (dependency, kinds)) in kinds {
            let unused = if kinds.iter().any(|kind| *kind != "dev") {
                (!shipped.contains(&key)).then_some("no use in src/ or build.rs")
            } else {
                (!anywhere.contains(&key)).then_some("dev-dependency with no use in the crate")
            };
            let Some(why) = unused else { continue };
            if sourceless
                .iter()
                .any(|(c, d, _)| *c == name && *d == dependency)
            {
                excused.insert((name, dependency));
            } else {
                problems.push(format!("{name} -> {dependency}: {why}"));
            }
        }
    }
    for (name, dependency, _) in sourceless {
        if !excused.contains(&(*name, *dependency)) {
            problems.push(format!(
                "{name} -> {dependency}: SOURCELESS lists it, but the crate uses it or does not declare it"
            ));
        }
    }
    let entries = manifest
        .lines()
        .skip_while(|line| line.trim() != "[workspace.dependencies]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .filter_map(|line| line.split_once('=').map(|(key, _)| key.trim()))
        .filter(|key| !key.is_empty() && !key.starts_with('#'));
    for entry in entries {
        if !declared.contains(entry) {
            problems.push(format!(
                "[workspace.dependencies] {entry}: no crate declares it"
            ));
        }
    }
    Ok(problems)
}

/// Names that a Rust file uses as the first segment of a path (`name::`), or
/// right after `use` or `extern crate`. Comments and string literals do not
/// count; macro arguments do.
fn path_roots(text: &str) -> syn::Result<BTreeSet<String>> {
    use syn::{buffer::Cursor, parse::Parser};
    fn tokens<'a>(mut cursor: Cursor<'a>, roots: &mut BTreeSet<String>) -> Cursor<'a> {
        let colon = |c: Cursor<'a>| c.punct().filter(|(p, _)| p.as_char() == ':');
        let mut previous = String::new();
        while !cursor.eof() {
            if let Some((inside, _, _, next)) = cursor.any_group() {
                tokens(inside, roots);
                previous.clear();
                cursor = next;
            } else if let Some((ident, next)) = cursor.ident() {
                let name = ident.to_string();
                if colon(next).and_then(|(_, after)| colon(after)).is_some()
                    || matches!(previous.as_str(), "use" | "crate")
                {
                    roots.insert(name.clone());
                }
                previous = name;
                cursor = next;
            } else if let Some((_, next)) = cursor.token_tree() {
                previous.clear();
                cursor = next;
            } else {
                break;
            }
        }
        cursor
    }
    let mut roots = BTreeSet::new();
    let parse =
        |input: syn::parse::ParseStream| input.step(|cursor| Ok(((), tokens(*cursor, &mut roots))));
    parse.parse_str(text)?;
    Ok(roots)
}
/// Every quality gate; `with_docs` false leaves the docs gate to its own job.
pub fn all(with_docs: bool) -> Result<Value> {
    rust("compile", None)?;
    rust("lints", None)?;
    allowlist(None)?;
    nested_cargo()?;
    outbound()?;
    bare_refusals(&root())?;
    schema(None)?;
    generators()?;
    doc_links(&root())?;
    generated()?;
    workflow(None)?;
    if with_docs {
        docs(None)?;
    }
    dependencies()?;
    Ok(
        json!({"quality":"format/compiler/Clippy/allowlist/nested-cargo/outbound/bare-refusals/schema/generators/doc-links/header/migration/workflow/dependencies","docs":with_docs}),
    )
}
pub fn qualify(gate: &str, args: &[String]) -> Result<Value> {
    let manifest = option(args, "--manifest-path")?;
    match gate {
        "format" | "compile" | "lints" => rust(gate, manifest.as_deref()),
        "allowlist" => allowlist(manifest.as_deref()),
        "nested-cargo" => nested_cargo(),
        "outbound" => outbound(),
        "bare-refusals" => bare_refusals(&root()),
        "schema-drift" => schema(option(args, "--schema")?.as_deref()),
        "generated-drift" => generated(),
        "doc-links" => doc_links(&root()),
        "workflow-security" => workflow(option(args, "--workflow")?.as_deref()),
        "privacy" => privacy(&option(args, "--source")?.unwrap_or(root())),
        "docs" => docs(manifest.as_deref()),
        "dependencies" => dependencies(),
        _ => Err("unknown quality gate".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BareRefusals, FIXTURES, HEADER, bare_refusals, check_workflow, copy_fixtures, doc_links,
        fixture_drift, header_drift, named_paths, outbound, refuse_outbound, starts_cargo,
        unused_dependencies, workflow_files,
    };
    use crate::checks::root;
    use serde_json::{Value, json};
    use std::{collections::BTreeSet, fs, path::Path};

    const UPLOAD: &str = "actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9";

    /// The committed C14 header passes the drift check, and any one-byte
    /// edit fails it.
    #[test]
    fn cur_034_header_drift() {
        let committed = fs::read(root().join(HEADER)).unwrap();
        header_drift(&committed).unwrap();
        for at in [0, committed.len() / 2, committed.len() - 1] {
            let mut edited = committed.clone();
            edited[at] ^= 1;
            let refused = header_drift(&edited).unwrap_err();
            assert!(refused.contains("cargo xtask generate header"), "{refused}");
        }
        let mut longer = committed.clone();
        longer.push(b'\n');
        header_drift(&longer).unwrap_err();
    }

    fn main_workflow(name: &str) -> Value {
        let path = root().join(".github/workflows").join(name);
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    /// A lock that pins every action main's workflows use.
    fn lock() -> Value {
        let mut uses = BTreeSet::new();
        for name in ["ci.yml", "native-supplemental.yml"] {
            for job in main_workflow(name)["jobs"].as_object().unwrap().values() {
                for step in job["steps"].as_array().unwrap() {
                    if let Some(action) = step["uses"].as_str() {
                        uses.insert(action.to_owned());
                    }
                }
            }
        }
        assert!(uses.contains(UPLOAD));
        json!({"actions": uses.iter().map(|u| json!({"uses": u})).collect::<Vec<_>>()})
    }

    /// Checks `workflow` as a file named `name`, in a directory that is not
    /// `.github/workflows`, so only the file name picks the rules.
    fn check(name: &str, workflow: &Value, lock: &Value) -> Result<Value, String> {
        let text = serde_json::to_string_pretty(workflow).unwrap();
        check_workflow(&Path::new("elsewhere").join(name), &text, lock)
    }

    fn rejects(name: &str, workflow: &Value, lock: &Value) {
        let error = check(name, workflow, lock).unwrap_err();
        assert!(error.starts_with("workflow security:"), "{error}");
        assert!(error.contains(name), "{error}");
    }

    fn native_steps(workflow: &mut Value) -> &mut Vec<Value> {
        workflow["jobs"]["observe"]["steps"].as_array_mut().unwrap()
    }

    /// The outbound check's answer for `source` as the file `file`.
    fn outbound_source(file: &str, source: &str) -> Result<(), String> {
        refuse_outbound(file, &named_paths(file, source)?)
    }

    #[test]
    fn cur_049_3_outbound_sources() {
        assert_eq!(outbound().map(|_| ()), Ok(()));
        let file = "crates/fixture/src/lib.rs";
        for (source, path) in [
            (
                "fn f() { let _ = std::net::TcpStream::connect(\"127.0.0.1:9\"); }",
                "std::net::TcpStream::connect",
            ),
            ("use tokio::net::TcpStream;", "tokio::net::TcpStream"),
            ("use std::process::Command;", "std::process::Command"),
            (
                "fn f() { let spawn = || std::process::Command::new(\"sh\"); }",
                "std::process::Command::new",
            ),
            (
                "struct Held { child: tokio::process::Child }",
                "tokio::process::Child",
            ),
            ("use std::process::*;", "std::process::*"),
            // A `use` alias expands before the check.
            (
                "use std::process as p;\nfn f() { p::Command::new(\"sh\"); }",
                "std::process::Command::new",
            ),
            (
                "use std::process::{self, exit};\nfn f() { process::Command::new(\"sh\"); }",
                "std::process::Command::new",
            ),
            (
                "fn f() { drop(format!(\"{:?}\", std::net::Ipv4Addr::LOCALHOST)); }",
                "std::net::Ipv4Addr::LOCALHOST",
            ),
        ] {
            let error = outbound_source(file, source).unwrap_err();
            assert!(error.contains(&format!("{file} names {path};")), "{error}");
        }
        for source in [
            "fn f() { std::process::exit(1) }",
            "fn f() -> u32 { std::process::id() }",
            "use std::process;\nfn f() -> u32 { process::id() }",
            "#[cfg(test)]\nmod tests {\n    use std::process::Command;\n}",
            "#[cfg(test)]\nfn spawn() { std::process::Command::new(\"sh\"); }",
        ] {
            assert_eq!(outbound_source(file, source), Ok(()), "{source}");
        }
    }

    #[test]
    fn main_workflows_pass_and_only_the_native_one_uploads() {
        let lock = lock();
        for (name, uploads) in [("ci.yml", false), ("native-supplemental.yml", true)] {
            assert_eq!(
                check(name, &main_workflow(name), &lock),
                Ok(json!({
                    "workflow": Path::new("elsewhere").join(name),
                    "credentials": false,
                    "uploads": uploads,
                })),
                "{name}"
            );
        }
    }

    #[test]
    fn the_native_workflow_uses_only_actions_in_the_lock() {
        let name = "native-supplemental.yml";
        let mut without_upload = lock();
        without_upload["actions"]
            .as_array_mut()
            .unwrap()
            .retain(|pin| pin["uses"] != UPLOAD);
        rejects(name, &main_workflow(name), &without_upload);

        let mut other_commit = main_workflow(name);
        for step in native_steps(&mut other_commit) {
            if step["uses"] == UPLOAD {
                step["uses"] =
                    "actions/upload-artifact@0000000000000000000000000000000000000000".into();
            }
        }
        rejects(name, &other_commit, &lock());

        let mut unlisted = main_workflow(name);
        native_steps(&mut unlisted).push(json!({
            "uses": "actions/setup-python@0000000000000000000000000000000000000000"
        }));
        rejects(name, &unlisted, &lock());
    }

    #[test]
    fn only_the_native_workflow_uploads_artifacts() {
        let lock = lock();
        let mut ci = main_workflow("ci.yml");
        ci["jobs"]["quality"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({"uses": UPLOAD, "with": {"name": "x", "path": "target"}}));
        rejects("ci.yml", &ci, &lock);
        rejects(
            "other.yml",
            &main_workflow("native-supplemental.yml"),
            &lock,
        );
    }

    #[test]
    fn the_native_workflow_keeps_the_shared_rules() {
        let name = "native-supplemental.yml";
        let lock = lock();
        let mut schedule = main_workflow(name);
        schedule["on"]["schedule"] = json!([{"cron": "0 6 * * *"}]);
        let mut write = main_workflow(name);
        write["permissions"]["contents"] = "write".into();
        let mut credentials = main_workflow(name);
        native_steps(&mut credentials)[0]["with"]["persist-credentials"] = true.into();
        for workflow in [schedule, write, credentials] {
            rejects(name, &workflow, &lock);
        }
    }

    #[test]
    fn only_ci_needs_the_gate_jobs() {
        let lock = lock();
        let native = main_workflow("native-supplemental.yml");
        assert!(native["jobs"].get("quality").is_none());
        assert!(check("native-supplemental.yml", &native, &lock).is_ok());
        for job in ["quality", "core", "msrv", "docs", "privacy", "doubleentry"] {
            let mut ci = main_workflow("ci.yml");
            ci["jobs"].as_object_mut().unwrap().remove(job);
            rejects("ci.yml", &ci, &lock);
        }
    }

    #[test]
    fn every_workflow_file_ends_in_yml() {
        let dir = std::env::temp_dir().join(format!("currents-workflows-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in ["b.yml", "a.yml"] {
            fs::write(dir.join(name), "{}\n").unwrap();
        }
        let listed = workflow_files(&dir);
        fs::write(dir.join("c.yaml"), "{}\n").unwrap();
        let error = workflow_files(&dir).unwrap_err();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(listed, Ok(vec![dir.join("a.yml"), dir.join("b.yml")]));
        assert!(error.contains("c.yaml does not end in .yml"), "{error}");
    }

    #[test]
    fn a_fixture_the_generator_would_change_fails() {
        assert!(fixture_drift(&root()).is_ok());
        let copy = std::env::temp_dir().join(format!("currents-drift-{}", std::process::id()));
        copy_fixtures(&root(), &copy).unwrap();
        fs::write(copy.join(FIXTURES).join("records.json"), "[]\n").unwrap();
        let error = fixture_drift(&copy).unwrap_err();
        fs::remove_dir_all(&copy).unwrap();
        assert!(error.contains("records.json"), "{error}");
        assert!(!error.contains("command.json"), "{error}");
    }

    #[test]
    fn a_broken_doc_link_or_anchor_fails() {
        assert!(doc_links(&root()).is_ok());
        let dir = std::env::temp_dir().join(format!("currents-links-{}", std::process::id()));
        fs::create_dir_all(dir.join("docs/planning")).unwrap();
        fs::write(dir.join("docs/planning/manifest.json"), "{}\n").unwrap();
        fs::write(
            dir.join("docs/guide.md"),
            "# Guide\n\n## Shared `contracts`, v2\n\n<a id=\"c12\"></a>\n",
        )
        .unwrap();
        let good = "[a](docs/guide.md#shared-contracts-v2) [b](docs/guide.md#c12) \
                    [c](https://github.com/shaug/currents/blob/main/docs/planning/manifest.json) \
                    [d](https://example.com/missing)\n";
        fs::write(dir.join("README.md"), good).unwrap();
        let passed = doc_links(&dir);
        fs::write(
            dir.join("README.md"),
            "[a](docs/missing.md) [b](docs/guide.md#nowhere) \
             [c](https://github.com/shaug/currents/blob/main/docs/planning/README.md) /tmp/x\n",
        )
        .unwrap();
        let error = doc_links(&dir).unwrap_err();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(passed, Ok(json!({"files": 2, "links": 4})));
        for expected in [
            "broken local link README.md -> docs/missing.md",
            "broken anchor README.md -> docs/guide.md#nowhere",
            "broken main-branch link README.md -> https://github.com/shaug/currents/blob/main/docs/planning/README.md",
            "private material marker /tmp/ in README.md",
        ] {
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn finds_dependencies_with_no_use() {
        let dir = std::env::temp_dir().join(format!("currents-unused-{}", std::process::id()));
        for (path, text) in [
            (
                "src/lib.rs",
                "use serde::Serialize;\n\
                 // tokio::spawn appears only in this comment.\n\
                 /// time::Date appears only in this doc comment.\n\
                 pub fn f() -> &'static str { assert!(sha2::ok()); \"thiserror::Error\" }\n",
            ),
            (
                "tests/flow.rs",
                "#[test] fn t() { uuid::new(); serde_json::json!({\"a\": tempfile::dir()}); tzdb::get(); }\n",
            ),
            ("examples/demo.rs", "extern crate csv;\nfn main() {}\n"),
            ("build.rs", "fn main() { cc::Build::new(); }\n"),
        ] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let dependency = |name: &str, kind: Option<&str>| json!({"name": name, "kind": kind});
        let metadata = json!({"packages": [{
            "name": "currents-demo",
            "manifest_path": dir.join("Cargo.toml"),
            "dependencies": [
                dependency("serde", None),
                dependency("sha2", None),
                dependency("serde_json", None),
                dependency("tokio", None),
                dependency("time", None),
                dependency("thiserror", None),
                dependency("uuid", None),
                dependency("uuid", Some("dev")),
                dependency("libsqlite3-sys", None),
                dependency("cc", Some("build")),
                dependency("tempfile", Some("dev")),
                dependency("csv", Some("dev")),
                dependency("proptest", Some("dev")),
                {"name": "jiff-tzdb", "kind": "dev", "rename": "tzdb"},
            ],
        }]});
        let manifest = "[workspace]\nmembers = [\"demo\"]\n\n[workspace.dependencies]\n\
                        serde = \"1\"\n# clap = \"4\"\nclap = { version = \"4\" }\n\
                        jiff-tzdb = \"1\"\n\n[patch.crates-io]\nunused = { path = \"x\" }\n";
        let sourceless = [
            ("currents-demo", "libsqlite3-sys", "Build effect only."),
            ("currents-demo", "serde", "Stale: the crate uses it."),
            ("currents-gone", "zeroize", "Stale: no such crate."),
        ];
        let problems = unused_dependencies(&metadata, manifest, &sourceless).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            problems,
            [
                "currents-demo -> proptest: dev-dependency with no use in the crate",
                "currents-demo -> serde_json: no use in src/ or build.rs",
                "currents-demo -> thiserror: no use in src/ or build.rs",
                "currents-demo -> time: no use in src/ or build.rs",
                "currents-demo -> tokio: no use in src/ or build.rs",
                "currents-demo -> uuid: no use in src/ or build.rs",
                "currents-demo -> serde: SOURCELESS lists it, but the crate uses it or does not declare it",
                "currents-gone -> zeroize: SOURCELESS lists it, but the crate uses it or does not declare it",
                "[workspace.dependencies] clap: no crate declares it",
            ]
        );
    }

    #[test]
    fn finds_functions_that_start_cargo() {
        let source = r#"
            fn plain() { Command::new("cargo").arg("test"); }
            fn qualified() { let _ = std::process::Command::new(env!("CARGO")); }
            fn nested() { let f = || tokio::process::Command::new("cargo"); }
            fn other_programs() {
                Command::new("git");
                Command::new(std::env::current_exe().unwrap());
                Command::new(env!("CARGO_BIN_EXE_tool"));
                Some(other_programs);
            }
            impl Fixture { fn build(&self) { Command::new("cargo"); Command::new("cargo"); } }
            fn helper(args: &[&str]) { Command::new("cargo").args(args); }
            fn wrapper() { assert!(helper(&[]).is_ok()); }
            #[test] fn through_two_helpers() { let _ = wrapper(); }
            #[test] fn through_none() { other_programs(); }
            #[test] fn by_method(fixture: &Fixture) { fixture.build(); }
            #[test] fn by_path(fixture: &Fixture) { Fixture::build(fixture); }
        "#;
        let found = starts_cargo(&syn::parse_file(source).unwrap());
        let found: Vec<_> = found.iter().map(String::as_str).collect();
        assert_eq!(
            found,
            [
                "build",
                "by_method",
                "by_path",
                "helper",
                "nested",
                "plain",
                "qualified",
                "through_two_helpers",
                "wrapper"
            ]
        );
    }

    #[test]
    fn counts_bare_refusal_asserts_wherever_they_appear() {
        let source = r#"
            fn helper(r: Result<(), ()>) { assert!(r.is_err()); }
            #[cfg(test)]
            mod tests {
                #[test]
                fn t() {
                    assert!(parse("x").is_err(), "message {}", 1);
                    let check = |r: Result<(), ()>| std::assert!(r.is_err());
                    vec![assert!(
                        engine
                            .apply(&state)
                            .is_err()
                    )];
                    assert!(r.is_ok());
                    assert!(!r.is_err());
                    assert!(r.is_err() && other);
                    assert!(r.is_err(5));
                    assert_eq!(r.is_err(), true);
                    debug_assert!(r.is_err());
                    vec![0; { assert!(f().is_err()); 3 }];
                    tokio::select! { r = f() => assert!(r.is_err()), }
                }
            }
            proptest! {
                #[test]
                fn p(x in 0u8..3) { assert!(f(x).is_err()); assert!(f(x).is_ok()); }
            }
        "#;
        let mut counter = BareRefusals::default();
        syn::visit::Visit::visit_file(&mut counter, &syn::parse_file(source).unwrap());
        assert_eq!(counter.0, 7);
    }

    #[test]
    fn bare_refusals_must_match_their_list() {
        let root = std::env::temp_dir().join(format!("currents-bare-{}", std::process::id()));
        let file = "crates/demo/tests/checks.rs";
        let check = |body: &str, list: &str| {
            fs::create_dir_all(root.join("crates/demo/tests")).unwrap();
            fs::create_dir_all(root.join("docs")).unwrap();
            fs::write(root.join(file), body).unwrap();
            fs::write(root.join("docs/bare-refusals.json"), list).unwrap();
            bare_refusals(&root)
        };
        let one =
            "#[test] fn t() {\n    assert!(\n        apply()\n            .is_err()\n    );\n}\n";
        let two = "#[test] fn t() { assert!(a().is_err()); assert!(b().is_err()); }\n";
        let none = "#[test] fn t() { assert!(a().is_ok()); }\n";
        let listed = format!(r#"{{"{file}": 1}}"#);
        let results = [
            check(one, &listed),
            check(two, &listed),
            check(none, &listed),
            check(one, "{}"),
            check(none, r#"{"crates/demo/tests/gone.rs": 1}"#),
            check(none, &format!(r#"{{"{file}": 0}}"#)),
        ];
        fs::remove_dir_all(&root).unwrap();
        let [Ok(passed), more, fewer, unlisted, missing, zero] = results else {
            unreachable!()
        };
        assert_eq!(passed, json!({"bare_refusals": 1}));
        let more = more.unwrap_err();
        assert!(
            more.contains(&format!("{file}: found 2, listed 1")),
            "{more}"
        );
        assert!(more.contains("refuses(result"), "{more}");
        let fewer = fewer.unwrap_err();
        assert!(
            fewer.contains(&format!("{file}: found 0, listed 1")),
            "{fewer}"
        );
        assert!(fewer.contains("Lower or remove"), "{fewer}");
        let unlisted = unlisted.unwrap_err();
        assert!(
            unlisted.contains(&format!("{file}: found 1, listed 0")),
            "{unlisted}"
        );
        let missing = missing.unwrap_err();
        assert!(
            missing.contains("crates/demo/tests/gone.rs: no such file"),
            "{missing}"
        );
        let zero = zero.unwrap_err();
        assert!(zero.contains(&format!("{file}: listed with 0")), "{zero}");
    }
}
