#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    Eq,
    Ne,
    Same,
    NotSame,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinOp {
    pub fn prec(self) -> u8 {
        match self {
            Self::Mul | Self::Div | Self::Mod => 80,
            Self::Add | Self::Sub => 70,
            Self::Shl | Self::Shr | Self::UShr | Self::BitAnd | Self::BitOr | Self::BitXor => 60,
            Self::Eq
            | Self::Ne
            | Self::Same
            | Self::NotSame
            | Self::Lt
            | Self::Le
            | Self::Gt
            | Self::Ge => 50,
            Self::And => 40,
            Self::Or => 30,
        }
    }

    #[allow(dead_code)]
    pub fn is_assign_base(self) -> bool {
        matches!(
            self,
            Self::Add
                | Self::Sub
                | Self::Mul
                | Self::Div
                | Self::Mod
                | Self::BitAnd
                | Self::BitOr
                | Self::BitXor
                | Self::Shl
                | Self::Shr
                | Self::UShr
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Plus,
    Not,
    BitNot,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub line: u32,
    pub kind: ExprKind,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Null,
    Int(i32),
    Float(f32),
    Str(String),
    Name(String),
    Array(Vec<Expr>),
    Hash(Vec<(Expr, Expr)>),
    Concat(Vec<Expr>),
    /// `index == None` is the append form `a[]`. `hash` selects `a{k}` over `a[k]`.
    Index {
        base: Box<Expr>,
        index: Option<Box<Expr>>,
        hash: bool,
    },
    Field {
        base: Box<Expr>,
        name: String,
    },
    Prop {
        base: Box<Expr>,
        name: String,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Method {
        recv: Box<Expr>,
        name: String,
        args: Vec<Expr>,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
        float: bool,
    },
    Assign {
        target: Box<Expr>,
        op: Option<BinOp>,
        value: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then: Box<Expr>,
        els: Box<Expr>,
    },
    Pre {
        inc: bool,
        target: Box<Expr>,
    },
    Post {
        inc: bool,
        target: Box<Expr>,
    },
    Stmt {
        body: Vec<Stmt>,
        result: Box<Expr>,
    },
}

impl Expr {
    pub fn new(line: u32, kind: ExprKind) -> Self {
        Self { line, kind }
    }
}

#[derive(Debug, Clone)]
pub struct Stmt {
    pub line: u32,
    pub kind: StmtKind,
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    Var {
        names: Vec<String>,
        init: Option<Expr>,
    },
    Expr(Expr),
    Block(Vec<Stmt>),
    If {
        cond: Expr,
        then: Box<Stmt>,
        els: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Box<Stmt>,
    },
    Foreach {
        names: Vec<String>,
        iter: Expr,
        body: Box<Stmt>,
    },
    Return {
        value: Option<Expr>,
        extra: Option<Expr>,
    },
    Break,
    Continue,
    Empty,
}

impl Stmt {
    pub fn new(line: u32, kind: StmtKind) -> Self {
        Self { line, kind }
    }
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
    pub line: u32,
    pub exported: bool,
}

#[derive(Debug)]
pub struct Parsed {
    pub classes: bool,
    pub imports: Vec<String>,
    pub functions: Vec<Function>,
    pub consts: Vec<ConstDecl>,
    pub init: Vec<Stmt>,
}

#[derive(Debug)]
pub enum ConstDecl {
    Value { name: String, expr: Expr, line: u32 },
    Group { items: Vec<ConstItem>, line: u32 },
}

#[derive(Debug)]
pub struct ConstItem {
    pub name: String,
    pub expr: Option<Expr>,
}
