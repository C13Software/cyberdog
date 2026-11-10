use crate::ast::*;
use crate::error::LangError;
use crate::lexer::{lex, Tok, Token};

pub fn parse(file: &str, src: &str) -> Result<Parsed, LangError> {
    let tokens = lex(file, src)?;
    let mut parser = Parser {
        file: file.to_string(),
        tokens,
        pos: 0,
    };
    parser.parse_script()
}

struct Parser {
    file: String,
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn line(&self) -> u32 {
        self.tokens
            .get(self.pos)
            .map(|t| t.line)
            .unwrap_or_else(|| self.tokens.last().map(|t| t.line).unwrap_or(1))
    }

    fn err(&self, message: impl Into<String>) -> LangError {
        LangError::new(&self.file, self.line(), message)
    }

    fn peek(&self) -> &Tok {
        &self.tokens[self.pos].tok
    }

    fn bump(&mut self) -> Tok {
        let tok = self.tokens[self.pos].tok.clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, expected: &Tok) -> bool {
        if std::mem::discriminant(self.peek()) == std::mem::discriminant(expected)
            && self.peek() == expected
        {
            self.bump();
            true
        } else {
            false
        }
    }

    fn is(&self, expected: &Tok) -> bool {
        self.peek() == expected
    }

    fn expect(&mut self, expected: &Tok, what: &str) -> Result<(), LangError> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(self.err(format!("expected {what}")))
        }
    }

    fn expect_ident(&mut self) -> Result<String, LangError> {
        match self.bump() {
            Tok::Ident(name) => Ok(name),
            _ => Err(self.err("expected a name")),
        }
    }

    fn parse_script(&mut self) -> Result<Parsed, LangError> {
        let mut parsed = Parsed {
            classes: false,
            imports: Vec::new(),
            functions: Vec::new(),
            consts: Vec::new(),
            init: Vec::new(),
        };
        while !self.is(&Tok::Eof) {
            match self.peek() {
                Tok::Use => {
                    self.bump();
                    match self.bump() {
                        Tok::Str(_) => parsed.classes = true,
                        _ => return Err(self.err("expected a string after use")),
                    }
                    self.expect(&Tok::Semi, "';'")?;
                }
                Tok::Import => {
                    self.bump();
                    match self.bump() {
                        Tok::Str(path) => parsed.imports.push(path),
                        _ => return Err(self.err("expected a string after import")),
                    }
                    self.expect(&Tok::Semi, "';'")?;
                }
                Tok::Function => parsed.functions.push(self.parse_function()?),
                Tok::Const => parsed.consts.push(self.parse_const()?),
                _ => parsed.init.push(self.statement()?),
            }
        }
        Ok(parsed)
    }

    fn parse_function(&mut self) -> Result<Function, LangError> {
        let line = self.line();
        self.expect(&Tok::Function, "'function'")?;
        let name = self.expect_ident()?;
        self.expect(&Tok::LParen, "'('")?;
        let mut params = Vec::new();
        if !self.is(&Tok::RParen) {
            loop {
                params.push(self.expect_ident()?);
                if self.eat(&Tok::Colon) {
                    self.skip_type()?;
                }
                if self.eat(&Tok::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(&Tok::RParen, "')'")?;
        if self.eat(&Tok::Colon) {
            self.skip_type()?;
        }
        let body = self.block()?;
        Ok(Function {
            exported: !name.starts_with('@'),
            name,
            params,
            body,
            line,
        })
    }

    fn skip_type(&mut self) -> Result<(), LangError> {
        if matches!(self.peek(), Tok::Ident(_)) {
            self.bump();
        } else {
            return Err(self.err("expected a type"));
        }
        loop {
            if self.eat(&Tok::LBrack) {
                if !self.is(&Tok::RBrack) {
                    self.skip_type()?;
                }
                self.expect(&Tok::RBrack, "']'")?;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_const(&mut self) -> Result<ConstDecl, LangError> {
        let line = self.line();
        self.expect(&Tok::Const, "'const'")?;
        if self.eat(&Tok::LBrace) {
            let mut items = Vec::new();
            if !self.is(&Tok::RBrace) {
                loop {
                    let name = self.expect_ident()?;
                    let expr = if self.eat(&Tok::Eq) {
                        Some(self.expression(0)?)
                    } else {
                        None
                    };
                    items.push(ConstItem { name, expr });
                    if self.eat(&Tok::Comma) {
                        if self.is(&Tok::RBrace) {
                            break;
                        }
                        continue;
                    }
                    break;
                }
            }
            self.expect(&Tok::RBrace, "'}'")?;
            self.expect(&Tok::Semi, "';'")?;
            Ok(ConstDecl::Group { items, line })
        } else {
            let name = self.expect_ident()?;
            self.expect(&Tok::Eq, "'='")?;
            let expr = self.expression(0)?;
            self.expect(&Tok::Semi, "';'")?;
            Ok(ConstDecl::Value { name, expr, line })
        }
    }

    fn block(&mut self) -> Result<Vec<Stmt>, LangError> {
        self.expect(&Tok::LBrace, "'{'")?;
        let mut body = Vec::new();
        while !self.is(&Tok::RBrace) && !self.is(&Tok::Eof) {
            body.push(self.statement()?);
        }
        self.expect(&Tok::RBrace, "'}'")?;
        Ok(body)
    }

    fn statement(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        match self.peek() {
            Tok::Semi => {
                self.bump();
                Ok(Stmt::new(line, StmtKind::Empty))
            }
            Tok::LBrace => Ok(Stmt::new(line, StmtKind::Block(self.block()?))),
            Tok::Var => self.parse_var(),
            Tok::If => self.parse_if(),
            Tok::While => self.parse_while(),
            Tok::Do => self.parse_do(),
            Tok::For => self.parse_for(),
            Tok::Foreach => self.parse_foreach(),
            Tok::Return => self.parse_return(),
            Tok::Break => {
                self.bump();
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::new(line, StmtKind::Break))
            }
            Tok::Continue => {
                self.bump();
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::new(line, StmtKind::Continue))
            }
            _ => {
                let expr = self.expression(0)?;
                self.expect(&Tok::Semi, "';'")?;
                Ok(Stmt::new(line, StmtKind::Expr(expr)))
            }
        }
    }

    fn parse_var(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::Var, "'var'")?;
        let mut names = Vec::new();
        if self.eat(&Tok::LParen) {
            loop {
                names.push(self.expect_ident()?);
                if self.eat(&Tok::Comma) {
                    continue;
                }
                break;
            }
            self.expect(&Tok::RParen, "')'")?;
            self.expect(&Tok::Eq, "'='")?;
            let init = self.expression(0)?;
            self.expect(&Tok::Semi, "';'")?;
            Ok(Stmt::new(
                line,
                StmtKind::Var {
                    names,
                    init: Some(init),
                },
            ))
        } else {
            names.push(self.expect_ident()?);
            if self.eat(&Tok::Colon) {
                self.skip_type()?;
            }
            let init = if self.eat(&Tok::Eq) {
                Some(self.expression(0)?)
            } else {
                None
            };
            self.expect(&Tok::Semi, "';'")?;
            Ok(Stmt::new(line, StmtKind::Var { names, init }))
        }
    }

    fn parse_if(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::If, "'if'")?;
        self.expect(&Tok::LParen, "'('")?;
        let cond = self.expression(0)?;
        self.expect(&Tok::RParen, "')'")?;
        let then = Box::new(self.statement()?);
        let els = if self.eat(&Tok::Else) {
            Some(Box::new(self.statement()?))
        } else {
            None
        };
        Ok(Stmt::new(line, StmtKind::If { cond, then, els }))
    }

    fn parse_while(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::While, "'while'")?;
        self.expect(&Tok::LParen, "'('")?;
        let cond = self.expression(0)?;
        self.expect(&Tok::RParen, "')'")?;
        let body = Box::new(self.statement()?);
        Ok(Stmt::new(line, StmtKind::While { cond, body }))
    }

    fn parse_do(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::Do, "'do'")?;
        let body = Box::new(self.statement()?);
        self.expect(&Tok::While, "'while'")?;
        self.expect(&Tok::LParen, "'('")?;
        let cond = self.expression(0)?;
        self.expect(&Tok::RParen, "')'")?;
        self.expect(&Tok::Semi, "';'")?;
        Ok(Stmt::new(line, StmtKind::DoWhile { body, cond }))
    }

    fn parse_for(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::For, "'for'")?;
        self.expect(&Tok::LParen, "'('")?;
        let init = if self.eat(&Tok::Semi) {
            None
        } else if self.is(&Tok::Var) {
            let stmt = self.parse_var_inside_for()?;
            self.expect(&Tok::Semi, "';'")?;
            Some(Box::new(stmt))
        } else {
            let expr = self.expression(0)?;
            self.expect(&Tok::Semi, "';'")?;
            Some(Box::new(Stmt::new(line, StmtKind::Expr(expr))))
        };
        let cond = if self.is(&Tok::Semi) {
            None
        } else {
            Some(self.expression(0)?)
        };
        self.expect(&Tok::Semi, "';'")?;
        let step = if self.is(&Tok::RParen) {
            None
        } else {
            Some(self.expression(0)?)
        };
        self.expect(&Tok::RParen, "')'")?;
        let body = Box::new(self.statement()?);
        Ok(Stmt::new(
            line,
            StmtKind::For {
                init,
                cond,
                step,
                body,
            },
        ))
    }

    fn parse_var_inside_for(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::Var, "'var'")?;
        let name = self.expect_ident()?;
        if self.eat(&Tok::Colon) {
            self.skip_type()?;
        }
        let init = if self.eat(&Tok::Eq) {
            Some(self.expression(0)?)
        } else {
            None
        };
        Ok(Stmt::new(
            line,
            StmtKind::Var {
                names: vec![name],
                init,
            },
        ))
    }

    fn parse_foreach(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::Foreach, "'foreach'")?;
        self.expect(&Tok::LParen, "'('")?;
        let _ = self.eat(&Tok::Var);
        let mut names = vec![self.expect_ident()?];
        if self.eat(&Tok::Comma) {
            let _ = self.eat(&Tok::Var);
            names.push(self.expect_ident()?);
        }
        self.expect(&Tok::In, "'in'")?;
        let iter = self.expression(0)?;
        self.expect(&Tok::RParen, "')'")?;
        let body = Box::new(self.statement()?);
        Ok(Stmt::new(line, StmtKind::Foreach { names, iter, body }))
    }

    fn parse_return(&mut self) -> Result<Stmt, LangError> {
        let line = self.line();
        self.expect(&Tok::Return, "'return'")?;
        if self.eat(&Tok::Semi) {
            return Ok(Stmt::new(
                line,
                StmtKind::Return {
                    value: None,
                    extra: None,
                },
            ));
        }
        let value = self.expression(0)?;
        let extra = if self.eat(&Tok::Comma) {
            Some(self.expression(0)?)
        } else {
            None
        };
        self.expect(&Tok::Semi, "';'")?;
        Ok(Stmt::new(
            line,
            StmtKind::Return {
                value: Some(value),
                extra,
            },
        ))
    }

    fn expression(&mut self, min: u8) -> Result<Expr, LangError> {
        let mut left = self.unary()?;
        loop {
            if self.is(&Tok::Question) && 20 >= min {
                let line = left.line;
                self.bump();
                let then = self.expression(21)?;
                self.expect(&Tok::Colon, "':'")?;
                let els = self.expression(20)?;
                left = Expr::new(
                    line,
                    ExprKind::Ternary {
                        cond: Box::new(left),
                        then: Box::new(then),
                        els: Box::new(els),
                    },
                );
                continue;
            }
            let Some((op, assign)) = self.peek_op() else {
                break;
            };
            let prec = if assign { 10 } else { op.prec() };
            if prec < min {
                break;
            }
            let line = self.line();
            let tok = self.bump();
            let next_min = if assign { prec } else { prec + 1 };
            let right = self.expression(next_min)?;
            if assign {
                if !is_lvalue(&left) {
                    return Err(self.err("invalid assignment target"));
                }
                left = Expr::new(
                    line,
                    ExprKind::Assign {
                        target: Box::new(left),
                        op: if matches!(tok, Tok::Eq) {
                            None
                        } else {
                            Some(op)
                        },
                        value: Box::new(right),
                    },
                );
            } else {
                left = Expr::new(
                    line,
                    ExprKind::Binary {
                        op,
                        left: Box::new(left),
                        right: Box::new(right),
                        float: false,
                    },
                );
            }
        }
        Ok(left)
    }

    fn peek_op(&self) -> Option<(BinOp, bool)> {
        Some(match self.peek() {
            Tok::Plus => (BinOp::Add, false),
            Tok::Minus => (BinOp::Sub, false),
            Tok::Star => (BinOp::Mul, false),
            Tok::Slash => (BinOp::Div, false),
            Tok::Percent => (BinOp::Mod, false),
            Tok::Amp => (BinOp::BitAnd, false),
            Tok::Pipe => (BinOp::BitOr, false),
            Tok::Caret => (BinOp::BitXor, false),
            Tok::Shl => (BinOp::Shl, false),
            Tok::Shr => (BinOp::Shr, false),
            Tok::UShr => (BinOp::UShr, false),
            Tok::EqEq => (BinOp::Eq, false),
            Tok::NotEq => (BinOp::Ne, false),
            Tok::EqEqEq => (BinOp::Same, false),
            Tok::NotEqEq => (BinOp::NotSame, false),
            Tok::Lt => (BinOp::Lt, false),
            Tok::Le => (BinOp::Le, false),
            Tok::Gt => (BinOp::Gt, false),
            Tok::Ge => (BinOp::Ge, false),
            Tok::AmpAmp => (BinOp::And, false),
            Tok::PipePipe => (BinOp::Or, false),
            Tok::Eq => (BinOp::Add, true),
            Tok::PlusEq => (BinOp::Add, true),
            Tok::MinusEq => (BinOp::Sub, true),
            Tok::StarEq => (BinOp::Mul, true),
            Tok::SlashEq => (BinOp::Div, true),
            Tok::PercentEq => (BinOp::Mod, true),
            Tok::AmpEq => (BinOp::BitAnd, true),
            Tok::PipeEq => (BinOp::BitOr, true),
            Tok::CaretEq => (BinOp::BitXor, true),
            Tok::ShlEq => (BinOp::Shl, true),
            Tok::ShrEq => (BinOp::Shr, true),
            Tok::UShrEq => (BinOp::UShr, true),
            _ => return None,
        })
    }

    fn unary(&mut self) -> Result<Expr, LangError> {
        let line = self.line();
        if self.eat(&Tok::PlusPlus) {
            let target = self.unary()?;
            return Ok(Expr::new(
                line,
                ExprKind::Pre {
                    inc: true,
                    target: Box::new(target),
                },
            ));
        }
        if self.eat(&Tok::MinusMinus) {
            let target = self.unary()?;
            return Ok(Expr::new(
                line,
                ExprKind::Pre {
                    inc: false,
                    target: Box::new(target),
                },
            ));
        }
        if self.eat(&Tok::Bang) {
            let expr = self.unary()?;
            return Ok(Expr::new(
                line,
                ExprKind::Unary {
                    op: UnOp::Not,
                    expr: Box::new(expr),
                },
            ));
        }
        if self.eat(&Tok::Tilde) {
            let expr = self.unary()?;
            return Ok(Expr::new(
                line,
                ExprKind::Unary {
                    op: UnOp::BitNot,
                    expr: Box::new(expr),
                },
            ));
        }
        if self.eat(&Tok::Minus) {
            let expr = self.unary()?;
            return Ok(Expr::new(
                line,
                ExprKind::Unary {
                    op: UnOp::Neg,
                    expr: Box::new(expr),
                },
            ));
        }
        if self.eat(&Tok::Plus) {
            let expr = self.unary()?;
            return Ok(Expr::new(
                line,
                ExprKind::Unary {
                    op: UnOp::Plus,
                    expr: Box::new(expr),
                },
            ));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, LangError> {
        let mut expr = self.primary()?;
        loop {
            let line = self.line();
            if self.eat(&Tok::LParen) {
                let args = self.arg_list()?;
                expr = Expr::new(
                    line,
                    ExprKind::Call {
                        callee: Box::new(expr),
                        args,
                    },
                );
            } else if self.eat(&Tok::LBrack) {
                if self.eat(&Tok::RBrack) {
                    expr = Expr::new(
                        line,
                        ExprKind::Index {
                            base: Box::new(expr),
                            index: None,
                            hash: false,
                        },
                    );
                } else {
                    let index = self.expression(0)?;
                    self.expect(&Tok::RBrack, "']'")?;
                    expr = Expr::new(
                        line,
                        ExprKind::Index {
                            base: Box::new(expr),
                            index: Some(Box::new(index)),
                            hash: false,
                        },
                    );
                }
            } else if self.eat(&Tok::Dot) {
                let name = self.expect_ident()?;
                if self.eat(&Tok::LParen) {
                    let args = self.arg_list()?;
                    expr = Expr::new(
                        line,
                        ExprKind::Method {
                            recv: Box::new(expr),
                            name,
                            args,
                        },
                    );
                } else {
                    expr = Expr::new(
                        line,
                        ExprKind::Prop {
                            base: Box::new(expr),
                            name,
                        },
                    );
                }
            } else if self.eat(&Tok::Arrow) {
                let name = self.expect_ident()?;
                expr = Expr::new(
                    line,
                    ExprKind::Field {
                        base: Box::new(expr),
                        name,
                    },
                );
            } else if self.eat(&Tok::PlusPlus) {
                expr = Expr::new(
                    line,
                    ExprKind::Post {
                        inc: true,
                        target: Box::new(expr),
                    },
                );
            } else if self.eat(&Tok::MinusMinus) {
                expr = Expr::new(
                    line,
                    ExprKind::Post {
                        inc: false,
                        target: Box::new(expr),
                    },
                );
            } else if self.is_hash_index() {
                self.bump();
                let key = self.expression(0)?;
                self.expect(&Tok::RBrace, "'}'")?;
                expr = Expr::new(
                    line,
                    ExprKind::Index {
                        base: Box::new(expr),
                        index: Some(Box::new(key)),
                        hash: true,
                    },
                );
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn is_hash_index(&self) -> bool {
        if !self.is(&Tok::LBrace) {
            return false;
        }
        // A hash index is `expr{key}`. Extended literals only start a primary.
        // Ambiguous `{` after a value is hash access when the interior is one expression.
        true
    }

    fn arg_list(&mut self) -> Result<Vec<Expr>, LangError> {
        let mut args = Vec::new();
        if !self.is(&Tok::RParen) {
            loop {
                args.push(self.expression(0)?);
                if self.eat(&Tok::Comma) {
                    if self.is(&Tok::RParen) {
                        break;
                    }
                    continue;
                }
                break;
            }
        }
        self.expect(&Tok::RParen, "')'")?;
        Ok(args)
    }

    fn primary(&mut self) -> Result<Expr, LangError> {
        let line = self.line();
        match self.peek().clone() {
            Tok::Null => {
                self.bump();
                Ok(Expr::new(line, ExprKind::Null))
            }
            Tok::True => {
                self.bump();
                Ok(Expr::new(line, ExprKind::Int(1)))
            }
            Tok::False => {
                self.bump();
                Ok(Expr::new(line, ExprKind::Int(0)))
            }
            Tok::Int(n) => {
                self.bump();
                Ok(Expr::new(line, ExprKind::Int(n)))
            }
            Tok::Float(n) => {
                self.bump();
                Ok(Expr::new(line, ExprKind::Float(n)))
            }
            Tok::Str(s) => {
                self.bump();
                Ok(Expr::new(line, ExprKind::Str(s)))
            }
            Tok::Ident(name) => {
                self.bump();
                Ok(Expr::new(line, ExprKind::Name(name)))
            }
            Tok::LParen => {
                self.bump();
                let expr = self.expression(0)?;
                self.expect(&Tok::RParen, "')'")?;
                Ok(expr)
            }
            Tok::LBrack => self.array_literal(line),
            Tok::LBrace => {
                self.bump();
                self.extended(line)
            }
            _ => Err(self.err("expected an expression")),
        }
    }

    fn array_literal(&mut self, line: u32) -> Result<Expr, LangError> {
        self.expect(&Tok::LBrack, "'['")?;
        let mut items = Vec::new();
        if !self.is(&Tok::RBrack) {
            loop {
                items.push(self.expression(0)?);
                if self.eat(&Tok::Comma) {
                    if self.is(&Tok::RBrack) {
                        break;
                    }
                    continue;
                }
                break;
            }
        }
        self.expect(&Tok::RBrack, "']'")?;
        Ok(Expr::new(line, ExprKind::Array(items)))
    }

    fn extended(&mut self, line: u32) -> Result<Expr, LangError> {
        if self.eat(&Tok::RBrace) {
            return Ok(Expr::new(line, ExprKind::Hash(Vec::new())));
        }
        if self.starts_statement_expr() {
            return self.statement_expr(line);
        }
        match self.classify_brace()? {
            BraceForm::Hash => self.hash_literal(line),
            BraceForm::Concat => self.concat_literal(line),
            BraceForm::Float => {
                let expr = floatify(self.expression(0)?);
                self.expect(&Tok::RBrace, "'}'")?;
                Ok(expr)
            }
            BraceForm::Single => {
                let expr = self.expression(0)?;
                self.expect(&Tok::RBrace, "'}'")?;
                Ok(Expr::new(line, ExprKind::Concat(vec![expr])))
            }
        }
    }

    fn starts_statement_expr(&self) -> bool {
        matches!(
            self.peek(),
            Tok::Var
                | Tok::If
                | Tok::For
                | Tok::While
                | Tok::Do
                | Tok::Return
                | Tok::Foreach
                | Tok::Const
        )
    }

    fn statement_expr(&mut self, line: u32) -> Result<Expr, LangError> {
        let mut body = Vec::new();
        loop {
            if self.is(&Tok::RBrace) || self.is(&Tok::Eof) {
                return Err(self.err("statement expression is missing its result"));
            }
            if self.is(&Tok::Eq) {
                self.bump();
                let result = self.expression(0)?;
                let _ = self.eat(&Tok::Semi);
                self.expect(&Tok::RBrace, "'}'")?;
                return Ok(Expr::new(
                    line,
                    ExprKind::Stmt {
                        body,
                        result: Box::new(result),
                    },
                ));
            }
            body.push(self.statement()?);
        }
    }

    fn hash_literal(&mut self, line: u32) -> Result<Expr, LangError> {
        let mut pairs = Vec::new();
        loop {
            let key = self.expression(11)?;
            self.expect(&Tok::Colon, "':'")?;
            let value = self.expression(0)?;
            pairs.push((key, value));
            if self.eat(&Tok::Comma) {
                if self.is(&Tok::RBrace) {
                    break;
                }
                continue;
            }
            break;
        }
        self.expect(&Tok::RBrace, "'}'")?;
        Ok(Expr::new(line, ExprKind::Hash(pairs)))
    }

    fn concat_literal(&mut self, line: u32) -> Result<Expr, LangError> {
        let mut items = vec![self.expression(0)?];
        while self.eat(&Tok::Comma) {
            if self.is(&Tok::RBrace) {
                break;
            }
            items.push(self.expression(0)?);
        }
        self.expect(&Tok::RBrace, "'}'")?;
        Ok(Expr::new(line, ExprKind::Concat(items)))
    }

    fn classify_brace(&self) -> Result<BraceForm, LangError> {
        let mut i = self.pos;
        let mut braces = 1i32;
        let mut parens = 0i32;
        let mut brackets = 0i32;
        let mut comma = false;
        let mut colon = false;
        let mut question = false;
        let mut arith = false;
        let mut prev_value = false;
        while i < self.tokens.len() && braces > 0 {
            let top = braces == 1 && parens == 0 && brackets == 0;
            match &self.tokens[i].tok {
                Tok::LBrace => braces += 1,
                Tok::RBrace => {
                    braces -= 1;
                    if braces == 0 {
                        break;
                    }
                    if braces == 1 && parens == 0 && brackets == 0 {
                        prev_value = true;
                    }
                }
                Tok::LParen => {
                    if braces == 1 {
                        parens += 1;
                    }
                }
                Tok::RParen => {
                    if braces == 1 && parens > 0 {
                        parens -= 1;
                        if parens == 0 && brackets == 0 {
                            prev_value = true;
                        }
                    }
                }
                Tok::LBrack => {
                    if braces == 1 {
                        brackets += 1;
                    }
                }
                Tok::RBrack => {
                    if braces == 1 && brackets > 0 {
                        brackets -= 1;
                        if parens == 0 && brackets == 0 {
                            prev_value = true;
                        }
                    }
                }
                Tok::Comma if top => {
                    comma = true;
                    prev_value = false;
                }
                Tok::Colon if top => {
                    colon = true;
                    prev_value = false;
                }
                Tok::Question if top => {
                    question = true;
                    prev_value = false;
                }
                Tok::Plus | Tok::Minus if top => {
                    if prev_value {
                        arith = true;
                    }
                    prev_value = false;
                }
                Tok::Star | Tok::Slash | Tok::Percent if top => {
                    arith = true;
                    prev_value = false;
                }
                Tok::Ident(_)
                | Tok::Int(_)
                | Tok::Float(_)
                | Tok::Str(_)
                | Tok::Null
                | Tok::True
                | Tok::False
                    if top =>
                {
                    prev_value = true;
                }
                Tok::Eof => break,
                _ if top => prev_value = false,
                _ => {}
            }
            i += 1;
        }
        if braces != 0 {
            return Err(self.err("unclosed '{'"));
        }
        if comma && colon && !question {
            Ok(BraceForm::Hash)
        } else if comma {
            Ok(BraceForm::Concat)
        } else if colon && !question {
            Ok(BraceForm::Hash)
        } else if arith {
            Ok(BraceForm::Float)
        } else {
            Ok(BraceForm::Single)
        }
    }
}

enum BraceForm {
    Hash,
    Concat,
    Float,
    Single,
}

fn is_lvalue(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::Name(_) | ExprKind::Index { .. } | ExprKind::Prop { .. } | ExprKind::Field { .. }
    )
}

fn floatify(expr: Expr) -> Expr {
    let line = expr.line;
    match expr.kind {
        ExprKind::Binary {
            op, left, right, ..
        } if matches!(
            op,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
        ) =>
        {
            Expr::new(
                line,
                ExprKind::Binary {
                    op,
                    left: Box::new(floatify(*left)),
                    right: Box::new(floatify(*right)),
                    float: true,
                },
            )
        }
        ExprKind::Unary {
            op: UnOp::Neg,
            expr,
        } => Expr::new(
            line,
            ExprKind::Unary {
                op: UnOp::Neg,
                expr: Box::new(floatify(*expr)),
            },
        ),
        ExprKind::Unary {
            op: UnOp::Plus,
            expr,
        } => floatify(*expr),
        other => Expr::new(line, other),
    }
}
