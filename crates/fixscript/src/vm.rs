use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use crate::ast::*;
use crate::error::LangError;
use crate::parser::parse;
use crate::value::{flush_denorm, Key, Value};

/// Host functions and object methods supplied by CyberDog.
///
/// Returning `Ok(None)` means the host does not implement that name. Returning
/// `Err` is a script-visible failure.
pub trait Host {
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Option<Value>, String> {
        let _ = (name, args);
        Ok(None)
    }

    fn method(
        &mut self,
        recv: &Value,
        name: &str,
        args: &[Value],
    ) -> Result<Option<Value>, String> {
        let _ = (recv, name, args);
        Ok(None)
    }

    fn prop(&mut self, recv: &Value, name: &str) -> Result<Option<Value>, String> {
        let _ = (recv, name);
        Ok(None)
    }

    fn set_prop(&mut self, recv: &Value, name: &str, value: Value) -> Result<bool, String> {
        let _ = (recv, name, value);
        Ok(false)
    }
}

impl Host for () {}

#[derive(Clone)]
struct Completed {
    value: Value,
    extra: Option<Value>,
    multi: bool,
}

impl Completed {
    fn just(value: Value) -> Self {
        Self {
            value,
            extra: None,
            multi: false,
        }
    }

    fn pair(value: Value, extra: Value) -> Self {
        Self {
            value,
            extra: Some(extra),
            multi: true,
        }
    }
}

enum Flow {
    Next,
    Return(Completed),
    Break,
    Continue,
}

/// A compiled FixScript program with persistent globals.
pub struct Program {
    pub file: String,
    pub classes: bool,
    functions: HashMap<String, Vec<Function>>,
    consts: HashMap<String, Value>,
    globals: RefCell<HashMap<String, Value>>,
    init: Vec<Stmt>,
    inited: Cell<bool>,
    pub max_steps: u64,
    logs: RefCell<Vec<String>>,
}

impl Program {
    pub fn has_function(&self, name: &str) -> bool {
        self.functions.contains_key(name)
    }

    pub fn function_arity(&self, name: &str) -> Option<usize> {
        self.functions
            .get(name)
            .and_then(|fns| fns.first())
            .map(|f| f.params.len())
    }

    pub fn take_logs(&self) -> Vec<String> {
        std::mem::take(&mut *self.logs.borrow_mut())
    }

    pub fn call(
        &self,
        host: &mut dyn Host,
        name: &str,
        args: &[Value],
    ) -> Result<Value, LangError> {
        let mut vm = Vm {
            program: self,
            host,
            steps: 0,
            depth: 0,
            stack: Vec::new(),
            loops: 0,
        };
        if !self.inited.get() {
            let mut frame = HashMap::new();
            for stmt in &self.init {
                match vm.exec_stmt(&mut frame, stmt, false)? {
                    Flow::Next => {}
                    Flow::Return(_) => {
                        return Err(vm.fail(stmt.line, "return outside a function"));
                    }
                    Flow::Break | Flow::Continue => {
                        return Err(vm.fail(stmt.line, "loop control outside a loop"));
                    }
                }
            }
            self.inited.set(true);
        }
        let completed = vm.call_name(name, args.to_vec(), 1)?;
        if completed.multi && completed.extra.as_ref().is_some_and(|v| v.truthy()) {
            let detail = completed.extra.unwrap().to_display();
            return Err(vm.fail(1, detail));
        }
        Ok(completed.value)
    }
}

pub fn compile(file: &str, src: &str) -> Result<Program, LangError> {
    let mut loading = Vec::new();
    compile_with(
        file,
        src,
        &mut |_| Err("import is not available".into()),
        &mut loading,
    )
}

pub fn compile_with(
    file: &str,
    src: &str,
    load: &mut dyn FnMut(&str) -> Result<String, String>,
    loading: &mut Vec<String>,
) -> Result<Program, LangError> {
    if loading.iter().any(|item| item == file) {
        return Err(LangError::new(file, 1, "circular import"));
    }
    loading.push(file.to_string());
    let parsed = parse(file, src)?;
    let mut functions: HashMap<String, Vec<Function>> = HashMap::new();
    let mut consts = HashMap::new();
    let mut init = Vec::new();
    for import in &parsed.imports {
        let source = load(import).map_err(|message| LangError::new(file, 1, message))?;
        let imported = compile_with(import, &source, load, loading)?;
        for (name, fns) in imported.functions {
            if name.starts_with('@') {
                continue;
            }
            let fns: Vec<_> = fns.into_iter().filter(|func| func.exported).collect();
            if !fns.is_empty() {
                functions.entry(name).or_default().extend(fns);
            }
        }
        for (name, value) in imported.consts {
            consts.entry(name).or_insert(value);
        }
        init.extend(imported.init);
    }
    for decl in &parsed.consts {
        eval_const_decl(file, decl, &mut consts, parsed.classes)?;
    }
    for func in parsed.functions {
        let bucket = functions.entry(func.name.clone()).or_default();
        if bucket
            .iter()
            .any(|existing| existing.params.len() == func.params.len())
        {
            loading.pop();
            return Err(LangError::new(
                file,
                func.line,
                format!(
                    "function {} #{} is already defined",
                    func.name,
                    func.params.len()
                ),
            ));
        }
        bucket.push(func);
    }
    init.extend(parsed.init);
    loading.pop();
    Ok(Program {
        file: file.to_string(),
        classes: parsed.classes,
        functions,
        consts,
        globals: RefCell::new(HashMap::new()),
        init,
        inited: Cell::new(false),
        max_steps: 1_000_000,
        logs: RefCell::new(Vec::new()),
    })
}

fn eval_const_decl(
    file: &str,
    decl: &ConstDecl,
    consts: &mut HashMap<String, Value>,
    classes: bool,
) -> Result<(), LangError> {
    match decl {
        ConstDecl::Value { name, expr, line } => {
            let value = eval_const(file, expr, consts, classes)?;
            if consts.insert(name.clone(), value).is_some() {
                return Err(LangError::new(
                    file,
                    *line,
                    format!("duplicate const {name}"),
                ));
            }
        }
        ConstDecl::Group { items, line } => {
            let mut next = 0i32;
            for item in items {
                if let Some(expr) = &item.expr {
                    let value = eval_const(file, expr, consts, classes)?;
                    next = value.as_int().ok_or_else(|| {
                        LangError::new(file, *line, "const group values must be integers")
                    })?;
                }
                if consts.contains_key(&item.name) {
                    return Err(LangError::new(
                        file,
                        *line,
                        format!("duplicate const {}", item.name),
                    ));
                }
                consts.insert(item.name.clone(), Value::Int(next));
                next = next.checked_add(1).ok_or_else(|| {
                    LangError::new(file, *line, "integer overflow in const group")
                })?;
            }
        }
    }
    Ok(())
}

fn eval_const(
    file: &str,
    expr: &Expr,
    consts: &HashMap<String, Value>,
    classes: bool,
) -> Result<Value, LangError> {
    let bad = |message: &str| LangError::new(file, expr.line, message);
    match &expr.kind {
        ExprKind::Null => Ok(Value::Null),
        ExprKind::Int(n) => Ok(Value::Int(*n)),
        ExprKind::Float(n) => Ok(Value::Float(*n)),
        ExprKind::Str(s) => Ok(Value::str(s.clone())),
        ExprKind::Name(name) => consts
            .get(name)
            .cloned()
            .ok_or_else(|| bad(&format!("unknown const {name}"))),
        ExprKind::Unary {
            op: UnOp::Neg,
            expr,
        } => {
            let value = eval_const(file, expr, consts, classes)?;
            match value.as_int() {
                Some(n) => n
                    .checked_neg()
                    .map(Value::Int)
                    .ok_or_else(|| bad("integer overflow")),
                None => Err(bad("const expression must be an integer")),
            }
        }
        ExprKind::Unary {
            op: UnOp::Plus,
            expr,
        } => eval_const(file, expr, consts, classes),
        ExprKind::Binary {
            op,
            left,
            right,
            float,
        } => {
            let a = eval_const(file, left, consts, classes)?;
            let b = eval_const(file, right, consts, classes)?;
            if *float {
                let (Some(x), Some(y)) = (a.as_f32(), b.as_f32()) else {
                    return Err(bad("const float expression expects numbers"));
                };
                let value = match op {
                    BinOp::Add => x + y,
                    BinOp::Sub => x - y,
                    BinOp::Mul => x * y,
                    BinOp::Div => x / y,
                    BinOp::Mod => x % y,
                    _ => return Err(bad("unsupported const operator")),
                };
                return Ok(Value::Float(flush_denorm(value)));
            }
            let (Some(x), Some(y)) = (a.as_int(), b.as_int()) else {
                return Err(bad("const expression must be an integer"));
            };
            let value = match op {
                BinOp::Add => x.checked_add(y),
                BinOp::Sub => x.checked_sub(y),
                BinOp::Mul => x.checked_mul(y),
                BinOp::Div => {
                    if y == 0 {
                        return Err(bad("division by zero"));
                    }
                    x.checked_div(y)
                }
                BinOp::Mod => {
                    if y == 0 {
                        return Err(bad("division by zero"));
                    }
                    x.checked_rem(y)
                }
                _ => None,
            };
            value.map(Value::Int).ok_or_else(|| bad("integer overflow"))
        }
        _ => Err(bad("const expression is too complex")),
    }
}

struct Vm<'a> {
    program: &'a Program,
    host: &'a mut dyn Host,
    steps: u64,
    depth: u32,
    stack: Vec<String>,
    loops: u32,
}

impl<'a> Vm<'a> {
    fn fail(&self, line: u32, message: impl Into<String>) -> LangError {
        LangError::new(&self.program.file, line, message).with_stack(self.stack.clone())
    }

    fn tick(&mut self, line: u32) -> Result<(), LangError> {
        self.steps += 1;
        if self.steps > self.program.max_steps {
            Err(self.fail(line, "execution step limit exceeded"))
        } else {
            Ok(())
        }
    }

    fn call_name(
        &mut self,
        name: &str,
        args: Vec<Value>,
        line: u32,
    ) -> Result<Completed, LangError> {
        let func = self
            .program
            .functions
            .get(name)
            .and_then(|fns| fns.iter().find(|func| func.params.len() == args.len()))
            .cloned();
        if let Some(func) = func {
            return self.call_user(&func, args);
        }
        if self.program.functions.contains_key(name) {
            return Err(self.fail(
                line,
                format!("no overload of {name} accepts {} arguments", args.len()),
            ));
        }
        if is_builtin(name) {
            return self.builtin(line, name, &args);
        }
        match self.host.call(name, &args) {
            Ok(Some(value)) => Ok(Completed::just(value)),
            Ok(None) => Err(self.fail(line, format!("unknown function {name}"))),
            Err(message) => Err(self.fail(line, message)),
        }
    }

    fn call_user(&mut self, func: &Function, args: Vec<Value>) -> Result<Completed, LangError> {
        if self.depth >= 64 {
            return Err(self.fail(func.line, "call stack overflow"));
        }
        if args.len() != func.params.len() {
            return Err(self.fail(
                func.line,
                format!("{} expects {} arguments", func.name, func.params.len()),
            ));
        }
        self.depth += 1;
        self.stack.push(format!(
            "{} ({}:{})",
            func.name, self.program.file, func.line
        ));
        let mut frame = HashMap::new();
        for (name, value) in func.params.iter().zip(args) {
            frame.insert(name.clone(), value);
        }
        let flow = self.exec_block(&mut frame, &func.body, true)?;
        self.stack.pop();
        self.depth -= 1;
        match flow {
            Flow::Return(completed) => Ok(completed),
            Flow::Next => Ok(Completed::just(Value::Null)),
            Flow::Break | Flow::Continue => {
                Err(self.fail(func.line, "loop control outside a loop"))
            }
        }
    }

    fn exec_block(
        &mut self,
        frame: &mut HashMap<String, Value>,
        body: &[Stmt],
        local: bool,
    ) -> Result<Flow, LangError> {
        for stmt in body {
            match self.exec_stmt(frame, stmt, local)? {
                Flow::Next => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Next)
    }

    fn exec_stmt(
        &mut self,
        frame: &mut HashMap<String, Value>,
        stmt: &Stmt,
        local: bool,
    ) -> Result<Flow, LangError> {
        self.tick(stmt.line)?;
        match &stmt.kind {
            StmtKind::Empty => Ok(Flow::Next),
            StmtKind::Block(body) => self.exec_block(frame, body, local),
            StmtKind::Expr(expr) => {
                self.eval(frame, expr, false)?;
                Ok(Flow::Next)
            }
            StmtKind::Var { names, init } => {
                if names.len() > 1 {
                    let completed = match init {
                        Some(expr) => self.eval(frame, expr, true)?,
                        None => Completed::just(Value::Null),
                    };
                    self.declare(frame, local, &names[0], completed.value)?;
                    self.declare(
                        frame,
                        local,
                        &names[1],
                        completed.extra.unwrap_or(Value::Null),
                    )?;
                    for name in names.iter().skip(2) {
                        self.declare(frame, local, name, Value::Null)?;
                    }
                } else {
                    let value = match init {
                        Some(expr) => self.eval(frame, expr, false)?.value,
                        None => Value::Null,
                    };
                    self.declare(frame, local, &names[0], value)?;
                }
                Ok(Flow::Next)
            }
            StmtKind::If { cond, then, els } => {
                if self.eval(frame, cond, false)?.value.truthy() {
                    self.exec_stmt(frame, then, local)
                } else if let Some(els) = els {
                    self.exec_stmt(frame, els, local)
                } else {
                    Ok(Flow::Next)
                }
            }
            StmtKind::While { cond, body } => {
                self.loops += 1;
                let flow = loop {
                    if !self.eval(frame, cond, false)?.value.truthy() {
                        break Flow::Next;
                    }
                    match self.exec_stmt(frame, body, local)? {
                        Flow::Break => break Flow::Next,
                        Flow::Continue => continue,
                        Flow::Return(v) => break Flow::Return(v),
                        Flow::Next => {}
                    }
                };
                self.loops -= 1;
                Ok(flow)
            }
            StmtKind::DoWhile { body, cond } => {
                self.loops += 1;
                let flow = loop {
                    match self.exec_stmt(frame, body, local)? {
                        Flow::Break => break Flow::Next,
                        Flow::Continue => {}
                        Flow::Return(v) => break Flow::Return(v),
                        Flow::Next => {}
                    }
                    if !self.eval(frame, cond, false)?.value.truthy() {
                        break Flow::Next;
                    }
                };
                self.loops -= 1;
                Ok(flow)
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(init) = init {
                    match self.exec_stmt(frame, init, local)? {
                        Flow::Next => {}
                        other => return Ok(other),
                    }
                }
                self.loops += 1;
                let flow = loop {
                    if let Some(cond) = cond {
                        if !self.eval(frame, cond, false)?.value.truthy() {
                            break Flow::Next;
                        }
                    }
                    match self.exec_stmt(frame, body, local)? {
                        Flow::Break => break Flow::Next,
                        Flow::Continue => {}
                        Flow::Return(v) => break Flow::Return(v),
                        Flow::Next => {}
                    }
                    if let Some(step) = step {
                        self.eval(frame, step, false)?;
                    }
                };
                self.loops -= 1;
                Ok(flow)
            }
            StmtKind::Foreach { names, iter, body } => {
                let value = self.eval(frame, iter, false)?.value;
                self.loops += 1;
                let flow = self.foreach(frame, stmt.line, names, &value, body, local)?;
                self.loops -= 1;
                Ok(flow)
            }
            StmtKind::Return { value, extra } => {
                let value = match value {
                    Some(expr) => self.eval(frame, expr, false)?.value,
                    None => Value::Null,
                };
                let completed = if let Some(extra) = extra {
                    Completed::pair(value, self.eval(frame, extra, false)?.value)
                } else {
                    Completed::just(value)
                };
                Ok(Flow::Return(completed))
            }
            StmtKind::Break => {
                if self.loops == 0 {
                    Err(self.fail(stmt.line, "break outside a loop"))
                } else {
                    Ok(Flow::Break)
                }
            }
            StmtKind::Continue => {
                if self.loops == 0 {
                    Err(self.fail(stmt.line, "continue outside a loop"))
                } else {
                    Ok(Flow::Continue)
                }
            }
        }
    }

    fn foreach(
        &mut self,
        frame: &mut HashMap<String, Value>,
        line: u32,
        names: &[String],
        value: &Value,
        body: &Stmt,
        local: bool,
    ) -> Result<Flow, LangError> {
        if names.len() == 2 {
            let pairs: Vec<(Value, Value)> = match value {
                Value::Map(map) => map
                    .borrow()
                    .entries
                    .iter()
                    .map(|(key, val)| {
                        let key = match key {
                            Key::Int(n) => Value::Int(*n),
                            Key::Str(s) => Value::str(s.clone()),
                        };
                        (key, val.clone())
                    })
                    .collect(),
                _ => return Err(self.fail(line, "foreach with two names expects a hash")),
            };
            for (key, val) in pairs {
                self.declare(frame, local, &names[0], key)?;
                self.declare(frame, local, &names[1], val)?;
                match self.exec_stmt(frame, body, local)? {
                    Flow::Break => return Ok(Flow::Next),
                    Flow::Continue => continue,
                    Flow::Return(v) => return Ok(Flow::Return(v)),
                    Flow::Next => {}
                }
            }
            return Ok(Flow::Next);
        }
        let items: Vec<Value> = match value {
            Value::Arr(items) => items.borrow().clone(),
            Value::Map(map) => map.borrow().entries.values().cloned().collect(),
            Value::Str(text) => text
                .borrow()
                .chars()
                .map(|ch| Value::Int(ch as i32))
                .collect(),
            _ => return Err(self.fail(line, "foreach expects an array, string, or hash")),
        };
        for item in items {
            self.declare(frame, local, &names[0], item)?;
            match self.exec_stmt(frame, body, local)? {
                Flow::Break => return Ok(Flow::Next),
                Flow::Continue => continue,
                Flow::Return(v) => return Ok(Flow::Return(v)),
                Flow::Next => {}
            }
        }
        Ok(Flow::Next)
    }

    fn declare(
        &mut self,
        frame: &mut HashMap<String, Value>,
        local: bool,
        name: &str,
        value: Value,
    ) -> Result<(), LangError> {
        if self.program.consts.contains_key(name) {
            return Err(self.fail(0, format!("cannot assign to const {name}")));
        }
        if local {
            frame.insert(name.to_string(), value);
        } else {
            self.program
                .globals
                .borrow_mut()
                .insert(name.to_string(), value);
        }
        Ok(())
    }

    fn lookup(
        &self,
        frame: &HashMap<String, Value>,
        name: &str,
        line: u32,
    ) -> Result<Value, LangError> {
        if let Some(value) = frame.get(name) {
            return Ok(value.clone());
        }
        if let Some(value) = self.program.globals.borrow().get(name) {
            return Ok(value.clone());
        }
        if let Some(value) = self.program.consts.get(name) {
            return Ok(value.clone());
        }
        if self.program.functions.contains_key(name) || is_builtin(name) {
            return Ok(Value::Func(name.to_string()));
        }
        Err(self.fail(line, format!("unknown name {name}")))
    }

    fn set_name(
        &self,
        frame: &mut HashMap<String, Value>,
        name: &str,
        value: Value,
        line: u32,
    ) -> Result<(), LangError> {
        if self.program.consts.contains_key(name) {
            return Err(self.fail(line, format!("cannot assign to const {name}")));
        }
        if frame.contains_key(name) {
            frame.insert(name.to_string(), value);
            return Ok(());
        }
        let mut globals = self.program.globals.borrow_mut();
        if globals.contains_key(name) {
            globals.insert(name.to_string(), value);
            return Ok(());
        }
        Err(self.fail(line, format!("assign to undeclared name {name}")))
    }

    fn eval(
        &mut self,
        frame: &mut HashMap<String, Value>,
        expr: &Expr,
        capture: bool,
    ) -> Result<Completed, LangError> {
        self.tick(expr.line)?;
        let completed = self.eval_inner(frame, expr, capture)?;
        if !capture && completed.multi && completed.extra.as_ref().is_some_and(|v| v.truthy()) {
            let detail = completed.extra.clone().unwrap().to_display();
            return Err(self.fail(expr.line, detail));
        }
        Ok(completed)
    }

    fn eval_inner(
        &mut self,
        frame: &mut HashMap<String, Value>,
        expr: &Expr,
        capture: bool,
    ) -> Result<Completed, LangError> {
        match &expr.kind {
            ExprKind::Null => Ok(Completed::just(Value::Null)),
            ExprKind::Int(n) => Ok(Completed::just(Value::Int(*n))),
            ExprKind::Float(n) => Ok(Completed::just(Value::Float(*n))),
            ExprKind::Str(s) => Ok(Completed::just(Value::str(s.clone()))),
            ExprKind::Name(name) => Ok(Completed::just(self.lookup(frame, name, expr.line)?)),
            ExprKind::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.eval(frame, item, false)?.value);
                }
                Ok(Completed::just(Value::arr(out)))
            }
            ExprKind::Hash(pairs) => {
                let mut map = indexmap::IndexMap::new();
                for (key, value) in pairs {
                    let key = self.eval(frame, key, false)?.value;
                    let value = self.eval(frame, value, false)?.value;
                    let Some(key) = key.key() else {
                        return Err(self.fail(expr.line, "hash keys must be integers or strings"));
                    };
                    map.insert(key, value);
                }
                Ok(Completed::just(Value::map(map)))
            }
            ExprKind::Concat(items) => {
                let mut text = String::new();
                for item in items {
                    text.push_str(&self.eval(frame, item, false)?.value.to_display());
                }
                Ok(Completed::just(Value::str(text)))
            }
            ExprKind::Unary { op, expr: inner } => {
                let value = self.eval(frame, inner, false)?.value;
                let value = self.unary(expr.line, *op, &value)?;
                Ok(Completed::just(value))
            }
            ExprKind::Binary {
                op,
                left,
                right,
                float,
            } => {
                if *op == BinOp::And {
                    let left = self.eval(frame, left, false)?.value;
                    if !left.truthy() {
                        return Ok(Completed::just(left));
                    }
                    return Ok(Completed::just(self.eval(frame, right, false)?.value));
                }
                if *op == BinOp::Or {
                    let left = self.eval(frame, left, false)?.value;
                    if left.truthy() {
                        return Ok(Completed::just(left));
                    }
                    return Ok(Completed::just(self.eval(frame, right, false)?.value));
                }
                let a = self.eval(frame, left, false)?.value;
                let b = self.eval(frame, right, false)?.value;
                let value = self.binary(expr.line, *op, *float, &a, &b)?;
                Ok(Completed::just(value))
            }
            ExprKind::Ternary { cond, then, els } => {
                if self.eval(frame, cond, false)?.value.truthy() {
                    self.eval(frame, then, capture)
                } else {
                    self.eval(frame, els, capture)
                }
            }
            ExprKind::Call { callee, args } => {
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(frame, arg, false)?.value);
                }
                if let ExprKind::Name(name) = &callee.kind {
                    return self.call_name(name, values, expr.line);
                }
                let callee = self.eval(frame, callee, false)?.value;
                match callee {
                    Value::Func(name) => self.call_name(&name, values, expr.line),
                    _ => Err(self.fail(expr.line, "value is not a function")),
                }
            }
            ExprKind::Method { recv, name, args } => {
                let recv = self.eval(frame, recv, false)?.value;
                let mut values = Vec::with_capacity(args.len());
                for arg in args {
                    values.push(self.eval(frame, arg, false)?.value);
                }
                if let Some(text) = recv.borrow_str() {
                    let value = string_method(&text, name, &values)
                        .map_err(|message| self.fail(expr.line, message))?;
                    return Ok(Completed::just(value));
                }
                match self.host.method(&recv, name, &values) {
                    Ok(Some(value)) => Ok(Completed::just(value)),
                    Ok(None) => Err(self.fail(expr.line, format!("unknown method {name}"))),
                    Err(message) => Err(self.fail(expr.line, message)),
                }
            }
            ExprKind::Prop { base, name } => {
                let recv = self.eval(frame, base, false)?.value;
                if name == "length" {
                    let len = length_of(&recv).map_err(|message| self.fail(expr.line, message))?;
                    return Ok(Completed::just(Value::Int(len)));
                }
                match self.host.prop(&recv, name) {
                    Ok(Some(value)) => Ok(Completed::just(value)),
                    Ok(None) => Err(self.fail(expr.line, format!("unknown property {name}"))),
                    Err(message) => Err(self.fail(expr.line, message)),
                }
            }
            ExprKind::Index { base, index, hash } => {
                let base_value = self.eval(frame, base, false)?.value;
                let index = match index {
                    Some(index) => Some(self.eval(frame, index, false)?.value),
                    None => None,
                };
                let value = self.read_index(expr.line, &base_value, index.as_ref(), *hash)?;
                Ok(Completed::just(value))
            }
            ExprKind::Field { base, name } => {
                let base_value = self.eval(frame, base, false)?.value;
                let index = self.lookup(frame, name, expr.line)?;
                let value = self.read_index(expr.line, &base_value, Some(&index), false)?;
                Ok(Completed::just(value))
            }
            ExprKind::Assign { target, op, value } => {
                let mut incoming = self.eval(frame, value, false)?.value;
                if let Some(op) = op {
                    let current = self.read_lvalue(frame, target)?;
                    incoming = self.binary(expr.line, *op, false, &current, &incoming)?;
                }
                self.write_lvalue(frame, target, incoming.clone())?;
                Ok(Completed::just(incoming))
            }
            ExprKind::Pre { inc, target } => {
                let updated = self.inc(expr.line, frame, target, *inc)?;
                Ok(Completed::just(updated))
            }
            ExprKind::Post { inc, target } => {
                let current = self.read_lvalue(frame, target)?;
                self.inc(expr.line, frame, target, *inc)?;
                Ok(Completed::just(current))
            }
            ExprKind::Stmt { body, result } => match self.exec_block(frame, body, true)? {
                Flow::Next => self.eval(frame, result, capture),
                Flow::Return(completed) => Ok(completed),
                Flow::Break | Flow::Continue => {
                    Err(self.fail(expr.line, "loop control inside a statement expression"))
                }
            },
        }
    }

    fn inc(
        &mut self,
        line: u32,
        frame: &mut HashMap<String, Value>,
        target: &Expr,
        inc: bool,
    ) -> Result<Value, LangError> {
        let current = self.read_lvalue(frame, target)?;
        let Some(n) = current.as_int() else {
            return Err(self.fail(line, "increment expects an integer"));
        };
        let updated = if inc {
            n.checked_add(1)
        } else {
            n.checked_sub(1)
        }
        .ok_or_else(|| self.fail(line, "integer overflow"))?;
        let value = Value::Int(updated);
        self.write_lvalue(frame, target, value.clone())?;
        Ok(value)
    }

    fn read_lvalue(
        &mut self,
        frame: &mut HashMap<String, Value>,
        expr: &Expr,
    ) -> Result<Value, LangError> {
        match &expr.kind {
            ExprKind::Name(name) => self.lookup(frame, name, expr.line),
            ExprKind::Index { base, index, hash } => {
                let base_value = self.eval(frame, base, false)?.value;
                let index = match index {
                    Some(index) => Some(self.eval(frame, index, false)?.value),
                    None => None,
                };
                self.read_index(expr.line, &base_value, index.as_ref(), *hash)
            }
            ExprKind::Field { base, name } => {
                let base_value = self.eval(frame, base, false)?.value;
                let index = self.lookup(frame, name, expr.line)?;
                self.read_index(expr.line, &base_value, Some(&index), false)
            }
            ExprKind::Prop { base, name } => {
                let recv = self.eval(frame, base, false)?.value;
                if name == "length" {
                    return length_of(&recv)
                        .map(Value::Int)
                        .map_err(|message| self.fail(expr.line, message));
                }
                match self.host.prop(&recv, name) {
                    Ok(Some(value)) => Ok(value),
                    Ok(None) => Err(self.fail(expr.line, format!("unknown property {name}"))),
                    Err(message) => Err(self.fail(expr.line, message)),
                }
            }
            _ => Err(self.fail(expr.line, "invalid assignment target")),
        }
    }

    fn write_lvalue(
        &mut self,
        frame: &mut HashMap<String, Value>,
        expr: &Expr,
        value: Value,
    ) -> Result<(), LangError> {
        match &expr.kind {
            ExprKind::Name(name) => self.set_name(frame, name, value, expr.line),
            ExprKind::Prop { base, name } => {
                let recv = self.eval(frame, base, false)?.value;
                match self.host.set_prop(&recv, name, value) {
                    Ok(true) => Ok(()),
                    Ok(false) => {
                        Err(self.fail(expr.line, format!("cannot assign property {name}")))
                    }
                    Err(message) => Err(self.fail(expr.line, message)),
                }
            }
            ExprKind::Index { base, index, hash } => {
                let base_value = self.eval(frame, base, false)?.value;
                let index = match index {
                    Some(index) => Some(self.eval(frame, index, false)?.value),
                    None => None,
                };
                self.write_index(expr.line, &base_value, index.as_ref(), *hash, value)
            }
            ExprKind::Field { base, name } => {
                let base_value = self.eval(frame, base, false)?.value;
                let index = self.lookup(frame, name, expr.line)?;
                self.write_index(expr.line, &base_value, Some(&index), false, value)
            }
            _ => Err(self.fail(expr.line, "invalid assignment target")),
        }
    }

    fn read_index(
        &self,
        line: u32,
        base: &Value,
        index: Option<&Value>,
        hash: bool,
    ) -> Result<Value, LangError> {
        let Some(index) = index else {
            return Err(self.fail(line, "missing index"));
        };
        if hash || (self.program.classes && matches!(base, Value::Map(_))) {
            let Some(key) = index.key() else {
                return Err(self.fail(line, "hash keys must be integers or strings"));
            };
            let Value::Map(map) = base else {
                return Err(self.fail(line, "value is not a hash"));
            };
            return Ok(map
                .borrow()
                .entries
                .get(&key)
                .cloned()
                .unwrap_or(Value::Null));
        }
        match base {
            Value::Str(text) => {
                let Some(idx) = index.as_int() else {
                    return Err(self.fail(line, "string index must be an integer"));
                };
                let ch = text
                    .borrow()
                    .chars()
                    .nth(idx as usize)
                    .ok_or_else(|| self.fail(line, "string index out of bounds"))?;
                Ok(Value::Int(ch as i32))
            }
            Value::Arr(items) => {
                let Some(idx) = index.as_int() else {
                    return Err(self.fail(line, "array index must be an integer"));
                };
                if idx < 0 {
                    return Err(self.fail(line, "array index out of bounds"));
                }
                items
                    .borrow()
                    .get(idx as usize)
                    .cloned()
                    .ok_or_else(|| self.fail(line, "array index out of bounds"))
            }
            Value::Map(_) => Err(self.fail(line, "use {} to index a hash")),
            _ => Err(self.fail(line, "value cannot be indexed")),
        }
    }

    fn write_index(
        &self,
        line: u32,
        base: &Value,
        index: Option<&Value>,
        hash: bool,
        value: Value,
    ) -> Result<(), LangError> {
        if index.is_none() {
            return match base {
                Value::Arr(items) => {
                    items.borrow_mut().push(value);
                    Ok(())
                }
                Value::Str(text) => push_string(&mut text.borrow_mut(), &value)
                    .map_err(|message| self.fail(line, message)),
                _ => Err(self.fail(line, "only arrays and strings can be appended")),
            };
        }
        let index = index.unwrap();
        if hash || (self.program.classes && matches!(base, Value::Map(_))) {
            let Some(key) = index.key() else {
                return Err(self.fail(line, "hash keys must be integers or strings"));
            };
            let Value::Map(map) = base else {
                return Err(self.fail(line, "value is not a hash"));
            };
            map.borrow_mut().entries.insert(key, value);
            return Ok(());
        }
        match base {
            Value::Arr(items) => {
                let Some(idx) = index.as_int() else {
                    return Err(self.fail(line, "array index must be an integer"));
                };
                if idx < 0 {
                    return Err(self.fail(line, "array index out of bounds"));
                }
                let mut items = items.borrow_mut();
                let slot = items
                    .get_mut(idx as usize)
                    .ok_or_else(|| self.fail(line, "array index out of bounds"))?;
                *slot = value;
                Ok(())
            }
            Value::Str(text) => {
                let Some(idx) = index.as_int() else {
                    return Err(self.fail(line, "string index must be an integer"));
                };
                let ch = match &value {
                    Value::Int(n) => char::from_u32(*n as u32),
                    Value::Str(s) => {
                        let s = s.borrow();
                        let mut chars = s.chars();
                        let ch = chars.next();
                        if chars.next().is_some() {
                            None
                        } else {
                            ch
                        }
                    }
                    _ => None,
                };
                let Some(ch) = ch else {
                    return Err(self.fail(line, "string slots expect a character"));
                };
                let mut chars: Vec<char> = text.borrow().chars().collect();
                let slot = chars
                    .get_mut(idx as usize)
                    .ok_or_else(|| self.fail(line, "string index out of bounds"))?;
                *slot = ch;
                *text.borrow_mut() = chars.into_iter().collect();
                Ok(())
            }
            _ => Err(self.fail(line, "value cannot be indexed")),
        }
    }

    fn unary(&self, line: u32, op: UnOp, value: &Value) -> Result<Value, LangError> {
        match op {
            UnOp::Not => Ok(Value::Int(if value.truthy() { 0 } else { 1 })),
            UnOp::Plus => {
                if let Some(n) = value.as_int() {
                    Ok(Value::Int(n))
                } else if let Some(n) = value.as_f32() {
                    Ok(Value::Float(n))
                } else {
                    Err(self.fail(line, "unary plus expects a number"))
                }
            }
            UnOp::Neg => {
                if let Some(n) = value.as_int() {
                    n.checked_neg()
                        .map(Value::Int)
                        .ok_or_else(|| self.fail(line, "integer overflow"))
                } else if matches!(value, Value::Float(_)) {
                    Ok(Value::Float(flush_denorm(-value.as_f32().unwrap())))
                } else if self.program.classes {
                    if let Some(n) = value.as_f32() {
                        Ok(Value::Float(flush_denorm(-n)))
                    } else {
                        Err(self.fail(line, "unary minus expects a number"))
                    }
                } else {
                    Err(self.fail(line, "unary minus expects an integer"))
                }
            }
            UnOp::BitNot => {
                let Some(n) = value.as_int() else {
                    return Err(self.fail(line, "bitwise not expects an integer"));
                };
                Ok(Value::Int(!n))
            }
        }
    }

    fn binary(
        &self,
        line: u32,
        op: BinOp,
        float: bool,
        a: &Value,
        b: &Value,
    ) -> Result<Value, LangError> {
        if float {
            return self.float_bin(line, op, a, b);
        }
        if self.program.classes && op == BinOp::Add && (a.is_string() || b.is_string()) {
            return Ok(Value::str(format!("{}{}", a.to_display(), b.to_display())));
        }
        if self.program.classes
            && matches!(
                op,
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
            )
            && (matches!(a, Value::Float(_)) || matches!(b, Value::Float(_)))
        {
            return self.float_bin(line, op, a, b);
        }
        match op {
            BinOp::Eq | BinOp::Ne | BinOp::Same | BinOp::NotSame => {
                let strict = matches!(op, BinOp::Same | BinOp::NotSame);
                let mut equal = values_equal(self.program.classes, a, b, strict)
                    .map_err(|message| self.fail(line, message))?;
                if matches!(op, BinOp::Ne | BinOp::NotSame) {
                    equal = !equal;
                }
                Ok(Value::Int(if equal { 1 } else { 0 }))
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let ordering = compare_values(self.program.classes, a, b)
                    .map_err(|message| self.fail(line, message))?;
                let ok = match op {
                    BinOp::Lt => ordering.is_lt(),
                    BinOp::Le => ordering.is_le(),
                    BinOp::Gt => ordering.is_gt(),
                    BinOp::Ge => ordering.is_ge(),
                    _ => false,
                };
                Ok(Value::Int(if ok { 1 } else { 0 }))
            }
            _ => {
                let (Some(x), Some(y)) = (a.as_int(), b.as_int()) else {
                    return Err(self.fail(line, "operator expects integers"));
                };
                let value = match op {
                    BinOp::Add => x.checked_add(y),
                    BinOp::Sub => x.checked_sub(y),
                    BinOp::Mul => x.checked_mul(y),
                    BinOp::Div => {
                        if y == 0 {
                            return Err(self.fail(line, "division by zero"));
                        }
                        x.checked_div(y)
                    }
                    BinOp::Mod => {
                        if y == 0 {
                            return Err(self.fail(line, "division by zero"));
                        }
                        x.checked_rem(y)
                    }
                    BinOp::BitAnd => Some(x & y),
                    BinOp::BitOr => Some(x | y),
                    BinOp::BitXor => Some(x ^ y),
                    BinOp::Shl => shift(x, y, true, false),
                    BinOp::Shr => shift(x, y, false, false),
                    BinOp::UShr => shift(x, y, false, true),
                    _ => None,
                };
                value
                    .map(Value::Int)
                    .ok_or_else(|| self.fail(line, "integer overflow"))
            }
        }
    }

    fn float_bin(&self, line: u32, op: BinOp, a: &Value, b: &Value) -> Result<Value, LangError> {
        let (Some(x), Some(y)) = (a.as_f32(), b.as_f32()) else {
            return Err(self.fail(line, "float operator expects numbers"));
        };
        if matches!(op, BinOp::Div | BinOp::Mod) && y == 0.0 {
            return Err(self.fail(line, "division by zero"));
        }
        let value = match op {
            BinOp::Add => x + y,
            BinOp::Sub => x - y,
            BinOp::Mul => x * y,
            BinOp::Div => x / y,
            BinOp::Mod => x % y,
            _ => return Err(self.fail(line, "operator is not a float operator")),
        };
        Ok(Value::Float(flush_denorm(value)))
    }

    fn builtin(&mut self, line: u32, name: &str, args: &[Value]) -> Result<Completed, LangError> {
        let value = match name {
            "length" => one(args).and_then(length_of).map(Value::Int),
            "min" => two_int(args).map(|(a, b)| Value::Int(a.min(b))),
            "max" => two_int(args).map(|(a, b)| Value::Int(a.max(b))),
            "clamp" => three_int(args).and_then(|[x, lo, hi]| {
                if lo > hi {
                    Err("clamp range is empty".into())
                } else {
                    Ok(Value::Int(x.clamp(lo, hi)))
                }
            }),
            "abs" => one_int(args).and_then(|n| {
                n.checked_abs()
                    .map(Value::Int)
                    .ok_or_else(|| "integer overflow".into())
            }),
            "int" => one(args).and_then(|v| {
                v.as_f32()
                    .map(|n| Value::Int(n as i32))
                    .ok_or_else(|| "int() expects a number".into())
            }),
            "float" => one(args).and_then(|v| {
                v.as_f32()
                    .map(|n| Value::Float(flush_denorm(n)))
                    .ok_or_else(|| "float() expects a number".into())
            }),
            "is_int" => one(args).map(|v| {
                Value::Int(if matches!(v, Value::Int(_) | Value::Null) {
                    1
                } else {
                    0
                })
            }),
            "is_float" => {
                one(args).map(|v| Value::Int(if matches!(v, Value::Float(_)) { 1 } else { 0 }))
            }
            "is_string" => one(args).map(|v| Value::Int(if v.is_string() { 1 } else { 0 })),
            "is_array" => one(args).map(|v| {
                Value::Int(if matches!(v, Value::Arr(_) | Value::Str(_)) {
                    1
                } else {
                    0
                })
            }),
            "is_hash" => {
                one(args).map(|v| Value::Int(if matches!(v, Value::Map(_)) { 1 } else { 0 }))
            }
            "is_handle" => {
                one(args).map(|v| Value::Int(if matches!(v, Value::Handle(_)) { 1 } else { 0 }))
            }
            "to_string" => one(args).map(|v| Value::str(v.to_display())),
            "log" => one(args).map(|v| {
                self.program.logs.borrow_mut().push(v.to_display());
                Value::Null
            }),
            "error" => one(args).map(|v| {
                let stack = Value::arr(self.stack.iter().cloned().map(Value::str).collect());
                Value::arr(vec![Value::str(v.to_display()), stack])
            }),
            "clone" => one(args).map(shallow_clone),
            "object_create" | "array_create" => one_int(args).and_then(|len| {
                if len < 0 {
                    Err("negative length".into())
                } else {
                    Ok(Value::arr(vec![Value::Null; len as usize]))
                }
            }),
            "hash_get" => hash_get(args),
            "hash_contains" => hash_contains(args),
            "hash_keys" => hash_keys(args),
            "hash_entry" => return hash_entry(args).map_err(|message| self.fail(line, message)),
            "array_extract" => array_extract(args),
            _ => return Err(self.fail(line, format!("unknown function {name}"))),
        }
        .map_err(|message| self.fail(line, message))?;
        Ok(Completed::just(value))
    }
}

fn hash_get(args: &[Value]) -> Result<Value, String> {
    if args.len() != 2 && args.len() != 3 {
        return Err("hash_get expects 2 or 3 arguments".into());
    }
    let key = args[1]
        .key()
        .ok_or("hash keys must be integers or strings")?;
    let Value::Map(map) = &args[0] else {
        return Err("hash_get expects a hash".into());
    };
    let fallback = if args.len() == 3 {
        args[2].clone()
    } else {
        Value::Null
    };
    Ok(map.borrow().entries.get(&key).cloned().unwrap_or(fallback))
}

fn hash_contains(args: &[Value]) -> Result<Value, String> {
    if args.len() != 2 {
        return Err("hash_contains expects 2 arguments".into());
    }
    let Some(key) = args[1].key() else {
        return Ok(Value::Int(0));
    };
    let Value::Map(map) = &args[0] else {
        return Err("hash_contains expects a hash".into());
    };
    Ok(Value::Int(if map.borrow().entries.contains_key(&key) {
        1
    } else {
        0
    }))
}

fn hash_keys(args: &[Value]) -> Result<Value, String> {
    let Value::Map(map) = one(args)? else {
        return Err("hash_keys expects a hash".into());
    };
    let keys = map
        .borrow()
        .entries
        .keys()
        .map(|key| match key {
            Key::Int(n) => Value::Int(*n),
            Key::Str(s) => Value::str(s.clone()),
        })
        .collect();
    Ok(Value::arr(keys))
}

fn hash_entry(args: &[Value]) -> Result<Completed, String> {
    if args.len() != 2 {
        return Err("hash_entry expects 2 arguments".into());
    }
    let Value::Map(map) = &args[0] else {
        return Err("hash_entry expects a hash".into());
    };
    let Some(idx) = args[1].as_int() else {
        return Err("hash index must be an integer".into());
    };
    if idx < 0 {
        return Ok(Completed::pair(Value::Null, Value::Null));
    }
    let map = map.borrow();
    let Some((key, value)) = map.entries.get_index(idx as usize) else {
        return Ok(Completed::pair(Value::Null, Value::Null));
    };
    let key = match key {
        Key::Int(n) => Value::Int(*n),
        Key::Str(s) => Value::str(s.clone()),
    };
    Ok(Completed::pair(key, value.clone()))
}

fn array_extract(args: &[Value]) -> Result<Value, String> {
    if args.len() != 3 {
        return Err("array_extract expects 3 arguments".into());
    }
    let start = args[1].as_int().ok_or("start must be an integer")?;
    let count = args[2].as_int().ok_or("count must be an integer")?;
    if start < 0 || count < 0 {
        return Err("negative extract".into());
    }
    match &args[0] {
        Value::Str(text) => {
            let chars: Vec<char> = text.borrow().chars().collect();
            let start = start as usize;
            if start > chars.len() {
                return Err("extract out of bounds".into());
            }
            let end = start.saturating_add(count as usize).min(chars.len());
            Ok(Value::str(chars[start..end].iter().collect::<String>()))
        }
        Value::Arr(items) => {
            let items = items.borrow();
            let start = start as usize;
            if start > items.len() {
                return Err("extract out of bounds".into());
            }
            let end = start.saturating_add(count as usize).min(items.len());
            Ok(Value::arr(items[start..end].to_vec()))
        }
        _ => Err("array_extract expects an array or string".into()),
    }
}

fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "length"
            | "min"
            | "max"
            | "clamp"
            | "abs"
            | "int"
            | "float"
            | "is_int"
            | "is_float"
            | "is_string"
            | "is_array"
            | "is_hash"
            | "is_handle"
            | "to_string"
            | "log"
            | "error"
            | "clone"
            | "object_create"
            | "array_create"
            | "hash_get"
            | "hash_contains"
            | "hash_keys"
            | "hash_entry"
            | "array_extract"
    )
}

fn length_of(value: &Value) -> Result<i32, String> {
    let len = match value {
        Value::Str(text) => text.borrow().chars().count(),
        Value::Arr(items) => items.borrow().len(),
        Value::Map(map) => map.borrow().entries.len(),
        _ => return Err("length() expects an array, string, or hash".into()),
    };
    i32::try_from(len).map_err(|_| "length does not fit in 32 bits".into())
}

fn one(args: &[Value]) -> Result<&Value, String> {
    if args.len() != 1 {
        Err(format!("expected 1 argument, got {}", args.len()))
    } else {
        Ok(&args[0])
    }
}

fn one_int(args: &[Value]) -> Result<i32, String> {
    one(args)?
        .as_int()
        .ok_or_else(|| "expected an integer".into())
}

fn two_int(args: &[Value]) -> Result<(i32, i32), String> {
    if args.len() != 2 {
        return Err("expected 2 arguments".into());
    }
    Ok((
        args[0].as_int().ok_or("expected an integer")?,
        args[1].as_int().ok_or("expected an integer")?,
    ))
}

fn three_int(args: &[Value]) -> Result<[i32; 3], String> {
    if args.len() != 3 {
        return Err("expected 3 arguments".into());
    }
    Ok([
        args[0].as_int().ok_or("expected an integer")?,
        args[1].as_int().ok_or("expected an integer")?,
        args[2].as_int().ok_or("expected an integer")?,
    ])
}

fn shallow_clone(value: &Value) -> Value {
    match value {
        Value::Arr(items) => Value::arr(items.borrow().clone()),
        Value::Map(map) => Value::map(map.borrow().entries.clone()),
        Value::Str(text) => Value::str(text.borrow().clone()),
        other => other.clone(),
    }
}

fn shift(value: i32, by: i32, left: bool, unsigned: bool) -> Option<i32> {
    if !(0..32).contains(&by) {
        return Some(0);
    }
    let by = by as u32;
    Some(if left {
        value.wrapping_shl(by)
    } else if unsigned {
        (value as u32).wrapping_shr(by) as i32
    } else {
        value.wrapping_shr(by)
    })
}

fn values_equal(classes: bool, a: &Value, b: &Value, strict: bool) -> Result<bool, String> {
    if strict {
        return Ok(a.same_bits(b));
    }
    if let (Some(x), Some(y)) = (a.as_int(), b.as_int()) {
        if !matches!(a, Value::Float(_)) && !matches!(b, Value::Float(_)) {
            return Ok(x == y);
        }
    }
    if classes {
        if matches!(a, Value::Float(_)) || matches!(b, Value::Float(_)) {
            if let (Some(x), Some(y)) = (a.as_f32(), b.as_f32()) {
                return Ok(x == y);
            }
        }
        if let (Some(x), Some(y)) = (a.borrow_str(), b.borrow_str()) {
            return Ok(x == y);
        }
        return Ok(false);
    }
    Err("comparison expects integers".into())
}

fn compare_values(classes: bool, a: &Value, b: &Value) -> Result<std::cmp::Ordering, String> {
    if classes {
        if let (Some(x), Some(y)) = (a.borrow_str(), b.borrow_str()) {
            return Ok(x.cmp(&y));
        }
    }
    if matches!(a, Value::Float(_)) || matches!(b, Value::Float(_)) {
        let (Some(x), Some(y)) = (a.as_f32(), b.as_f32()) else {
            return Err("comparison expects numbers".into());
        };
        return x.partial_cmp(&y).ok_or_else(|| "cannot compare NaN".into());
    }
    let (Some(x), Some(y)) = (a.as_int(), b.as_int()) else {
        return Err("comparison expects integers".into());
    };
    Ok(x.cmp(&y))
}

fn push_string(text: &mut String, value: &Value) -> Result<(), String> {
    match value {
        Value::Int(n) => {
            let ch = char::from_u32(*n as u32).ok_or("invalid code point")?;
            text.push(ch);
            Ok(())
        }
        Value::Str(extra) => {
            text.push_str(&extra.borrow());
            Ok(())
        }
        _ => Err("append expects a character or string".into()),
    }
}

fn string_method(text: &str, name: &str, args: &[Value]) -> Result<Value, String> {
    let chars: Vec<char> = text.chars().collect();
    match name {
        "substring" => {
            let start = args
                .first()
                .and_then(Value::as_int)
                .ok_or("substring expects a start")?;
            let end = if args.len() >= 2 {
                args[1].as_int().ok_or("substring end must be an integer")?
            } else {
                chars.len() as i32
            };
            if start < 0 || end < start {
                return Err("substring range is invalid".into());
            }
            let start = (start as usize).min(chars.len());
            let end = (end as usize).min(chars.len());
            Ok(Value::str(chars[start..end].iter().collect::<String>()))
        }
        "starts_with" => {
            let prefix = args
                .first()
                .and_then(Value::borrow_str)
                .ok_or("starts_with expects a string")?;
            Ok(Value::Int(if text.starts_with(&prefix) { 1 } else { 0 }))
        }
        "ends_with" => {
            let suffix = args
                .first()
                .and_then(Value::borrow_str)
                .ok_or("ends_with expects a string")?;
            Ok(Value::Int(if text.ends_with(&suffix) { 1 } else { 0 }))
        }
        "contains" => {
            let needle = args
                .first()
                .and_then(Value::borrow_str)
                .ok_or("contains expects a string")?;
            Ok(Value::Int(if text.contains(&needle) { 1 } else { 0 }))
        }
        "search_char" => {
            let ch = args
                .first()
                .and_then(Value::as_int)
                .ok_or("search_char expects a character")?;
            let from = if args.len() >= 2 {
                args[1].as_int().unwrap_or(0).max(0) as usize
            } else {
                0
            };
            let ch = char::from_u32(ch as u32).ok_or("invalid code point")?;
            Ok(Value::Int(
                chars
                    .iter()
                    .skip(from)
                    .position(|item| *item == ch)
                    .map(|n| (from + n) as i32)
                    .unwrap_or(-1),
            ))
        }
        "search_string" => {
            let needle = args
                .first()
                .and_then(Value::borrow_str)
                .ok_or("search_string expects a string")?;
            let from = if args.len() >= 2 {
                args[1].as_int().unwrap_or(0).max(0) as usize
            } else {
                0
            };
            let hay: String = chars.iter().skip(from).collect();
            Ok(Value::Int(
                hay.find(&needle)
                    .map(|byte| hay[..byte].chars().count() as i32 + from as i32)
                    .unwrap_or(-1),
            ))
        }
        "replace_string" | "replace" => {
            if args.len() < 2 {
                return Err("replace expects two strings".into());
            }
            let from = args[0].borrow_str().ok_or("replace expects strings")?;
            let to = args[1].borrow_str().ok_or("replace expects strings")?;
            Ok(Value::str(text.replace(&from, &to)))
        }
        "split" => {
            let parts: Vec<Value> = if let Some(ch) = args.first().and_then(Value::as_int) {
                let ch = char::from_u32(ch as u32).ok_or("invalid code point")?;
                text.split(ch).map(Value::str).collect()
            } else if let Some(sep) = args.first().and_then(Value::borrow_str) {
                text.split(&sep).map(Value::str).collect()
            } else {
                return Err("split expects a separator".into());
            };
            Ok(Value::arr(parts))
        }
        "trim" => Ok(Value::str(text.trim().to_string())),
        "to_lower_case" => Ok(Value::str(text.to_lowercase())),
        "to_upper_case" => Ok(Value::str(text.to_uppercase())),
        _ => Err(format!("unknown string method {name}")),
    }
}
