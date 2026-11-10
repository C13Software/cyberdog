use crate::error::LangError;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i32),
    Float(f32),
    Str(String),
    Function,
    Var,
    Const,
    If,
    Else,
    For,
    While,
    Do,
    Return,
    Break,
    Continue,
    Foreach,
    In,
    Import,
    Use,
    Null,
    True,
    False,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBrack,
    RBrack,
    Comma,
    Semi,
    Colon,
    Dot,
    Question,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Bang,
    Eq,
    EqEq,
    EqEqEq,
    NotEq,
    NotEqEq,
    Lt,
    Gt,
    Le,
    Ge,
    Shl,
    Shr,
    UShr,
    PlusPlus,
    MinusMinus,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    UShrEq,
    AmpAmp,
    PipePipe,
    Arrow,
    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
}

pub fn lex(file: &str, src: &str) -> Result<Vec<Token>, LangError> {
    let mut lexer = Lexer {
        file,
        src,
        i: 0,
        line: 1,
    };
    let mut out = Vec::new();
    loop {
        let tok = lexer.next_token()?;
        let is_eof = matches!(tok.tok, Tok::Eof);
        out.push(tok);
        if is_eof {
            break;
        }
    }
    Ok(out)
}

struct Lexer<'a> {
    file: &'a str,
    src: &'a str,
    i: usize,
    line: u32,
}

impl<'a> Lexer<'a> {
    fn err(&self, message: impl Into<String>) -> LangError {
        LangError::new(self.file, self.line, message)
    }

    fn rest(&self) -> &'a str {
        &self.src[self.i..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn starts(&self, s: &str) -> bool {
        self.rest().starts_with(s)
    }

    fn next_token(&mut self) -> Result<Token, LangError> {
        self.skip_ws_and_comments()?;
        let line = self.line;
        let Some(c) = self.peek() else {
            return Ok(Token {
                tok: Tok::Eof,
                line,
            });
        };
        let tok = match c {
            '(' => {
                self.bump();
                Tok::LParen
            }
            ')' => {
                self.bump();
                Tok::RParen
            }
            '{' => {
                self.bump();
                Tok::LBrace
            }
            '}' => {
                self.bump();
                Tok::RBrace
            }
            '[' => {
                self.bump();
                Tok::LBrack
            }
            ']' => {
                self.bump();
                Tok::RBrack
            }
            ',' => {
                self.bump();
                Tok::Comma
            }
            ';' => {
                self.bump();
                Tok::Semi
            }
            ':' => {
                self.bump();
                Tok::Colon
            }
            '?' => {
                self.bump();
                Tok::Question
            }
            '~' => {
                self.bump();
                Tok::Tilde
            }
            '^' => self.op2("^=", Tok::CaretEq, Tok::Caret),
            '%' => self.op2("%=", Tok::PercentEq, Tok::Percent),
            '*' => self.op2("*=", Tok::StarEq, Tok::Star),
            '/' => self.op2("/=", Tok::SlashEq, Tok::Slash),
            '.' => {
                let digit = self.rest()[1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit());
                if digit {
                    self.number()?
                } else {
                    self.bump();
                    Tok::Dot
                }
            }
            '&' => {
                if self.starts("&&") {
                    self.i += 2;
                    Tok::AmpAmp
                } else {
                    self.op2("&=", Tok::AmpEq, Tok::Amp)
                }
            }
            '|' => {
                if self.starts("||") {
                    self.i += 2;
                    Tok::PipePipe
                } else {
                    self.op2("|=", Tok::PipeEq, Tok::Pipe)
                }
            }
            '+' => {
                if self.starts("++") {
                    self.i += 2;
                    Tok::PlusPlus
                } else {
                    self.op2("+=", Tok::PlusEq, Tok::Plus)
                }
            }
            '-' => {
                if self.starts("->") {
                    self.i += 2;
                    Tok::Arrow
                } else if self.starts("--") {
                    self.i += 2;
                    Tok::MinusMinus
                } else {
                    self.op2("-=", Tok::MinusEq, Tok::Minus)
                }
            }
            '!' => {
                if self.starts("!==") {
                    self.i += 3;
                    Tok::NotEqEq
                } else if self.starts("!=") {
                    self.i += 2;
                    Tok::NotEq
                } else {
                    self.bump();
                    Tok::Bang
                }
            }
            '=' => {
                if self.starts("===") {
                    self.i += 3;
                    Tok::EqEqEq
                } else if self.starts("==") {
                    self.i += 2;
                    Tok::EqEq
                } else {
                    self.bump();
                    Tok::Eq
                }
            }
            '<' => {
                if self.starts("<<=") {
                    self.i += 3;
                    Tok::ShlEq
                } else if self.starts("<<") {
                    self.i += 2;
                    Tok::Shl
                } else if self.starts("<=") {
                    self.i += 2;
                    Tok::Le
                } else {
                    self.bump();
                    Tok::Lt
                }
            }
            '>' => {
                if self.starts(">>>=") {
                    self.i += 4;
                    Tok::UShrEq
                } else if self.starts(">>>") {
                    self.i += 3;
                    Tok::UShr
                } else if self.starts(">>=") {
                    self.i += 3;
                    Tok::ShrEq
                } else if self.starts(">>") {
                    self.i += 2;
                    Tok::Shr
                } else if self.starts(">=") {
                    self.i += 2;
                    Tok::Ge
                } else {
                    self.bump();
                    Tok::Gt
                }
            }
            '"' => self.string()?,
            '\'' => Tok::Int(self.char_literal()?),
            c if c.is_ascii_digit() => self.number()?,
            c if is_ident_start(c) || c == '@' => self.ident_or_keyword()?,
            _ => return Err(self.err(format!("unexpected character {c:?}"))),
        };
        Ok(Token { tok, line })
    }

    fn op2(&mut self, both: &str, yes: Tok, no: Tok) -> Tok {
        if self.starts(both) {
            self.i += both.len();
            yes
        } else {
            self.bump();
            no
        }
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), LangError> {
        loop {
            while matches!(self.peek(), Some(c) if c.is_whitespace()) {
                self.bump();
            }
            if self.starts("//") {
                while let Some(c) = self.peek() {
                    self.bump();
                    if c == '\n' {
                        break;
                    }
                }
                continue;
            }
            if self.starts("/*") {
                let start = self.line;
                self.i += 2;
                loop {
                    if self.peek().is_none() {
                        return Err(LangError::new(
                            self.file,
                            start,
                            "unterminated block comment",
                        ));
                    }
                    if self.starts("*/") {
                        self.i += 2;
                        break;
                    }
                    self.bump();
                }
                continue;
            }
            break;
        }
        Ok(())
    }

    fn ident_or_keyword(&mut self) -> Result<Tok, LangError> {
        let private = if self.peek() == Some('@') {
            self.bump();
            true
        } else {
            false
        };
        let start = self.i;
        if !self.peek().is_some_and(is_ident_start) {
            return Err(self.err("expected a name after '@'"));
        }
        self.bump();
        while self.peek().is_some_and(is_ident_cont) {
            self.bump();
        }
        let name = self.src[start..self.i].to_string();
        if private {
            return Ok(Tok::Ident(format!("@{name}")));
        }
        Ok(match name.as_str() {
            "function" => Tok::Function,
            "var" => Tok::Var,
            "const" => Tok::Const,
            "if" => Tok::If,
            "else" => Tok::Else,
            "for" => Tok::For,
            "while" => Tok::While,
            "do" => Tok::Do,
            "return" => Tok::Return,
            "break" => Tok::Break,
            "continue" => Tok::Continue,
            "foreach" => Tok::Foreach,
            "in" => Tok::In,
            "import" => Tok::Import,
            "use" => Tok::Use,
            "null" => Tok::Null,
            "true" => Tok::True,
            "false" => Tok::False,
            _ => Tok::Ident(name),
        })
    }

    fn number(&mut self) -> Result<Tok, LangError> {
        if self.starts("0x") || self.starts("0X") {
            self.i += 2;
            let start = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.bump();
            }
            if start == self.i {
                return Err(self.err("expected hexadecimal digits"));
            }
            let text = &self.src[start..self.i];
            if text.len() > 8 {
                return Err(self.err("hexadecimal literal does not fit in 32 bits"));
            }
            let value = u32::from_str_radix(text, 16)
                .map_err(|_| self.err("invalid hexadecimal literal"))?;
            return Ok(Tok::Int(value as i32));
        }
        let start = self.i;
        let mut is_float = false;
        if self.peek() == Some('.') {
            is_float = true;
            self.bump();
        }
        if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
            return Err(self.err("expected digits"));
        }
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        if !is_float && self.peek() == Some('.') {
            let after = self.rest()[1..].chars().next();
            if after.is_some_and(|c| c.is_ascii_digit()) {
                is_float = true;
                self.bump();
                while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.bump();
                }
            }
        }
        if matches!(self.peek(), Some('e') | Some('E')) {
            let save_i = self.i;
            let save_line = self.line;
            self.bump();
            if matches!(self.peek(), Some('+') | Some('-')) {
                self.bump();
            }
            if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                is_float = true;
                while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    self.bump();
                }
            } else {
                self.i = save_i;
                self.line = save_line;
            }
        }
        let text = &self.src[start..self.i];
        if is_float {
            let v: f32 = text
                .parse()
                .map_err(|_| self.err(format!("invalid float literal {text}")))?;
            Ok(Tok::Float(crate::value::flush_denorm(v)))
        } else {
            let v: i32 = text
                .parse()
                .map_err(|_| self.err(format!("integer literal {text} does not fit in 32 bits")))?;
            Ok(Tok::Int(v))
        }
    }

    fn string(&mut self) -> Result<Tok, LangError> {
        self.bump();
        let mut out = String::new();
        loop {
            let Some(c) = self.bump() else {
                return Err(self.err("unterminated string"));
            };
            match c {
                '"' => break,
                '\\' => out.push(self.escape(false)?),
                '\n' => return Err(self.err("newline in string literal")),
                _ => out.push(c),
            }
        }
        Ok(Tok::Str(out))
    }

    fn char_literal(&mut self) -> Result<i32, LangError> {
        self.bump();
        let mut bytes = Vec::new();
        loop {
            let Some(c) = self.bump() else {
                return Err(self.err("unterminated character literal"));
            };
            if c == '\'' {
                break;
            }
            let ch = if c == '\\' { self.escape(true)? } else { c };
            let mut buf = [0u8; 4];
            let encoded = ch.encode_utf8(&mut buf);
            if encoded.len() != 1 || bytes.len() == 4 {
                if bytes.is_empty() && encoded.len() >= 1 {
                    return Ok(ch as i32);
                }
                return Err(self.err("character literal is too long"));
            }
            bytes.push(encoded.as_bytes()[0]);
        }
        if bytes.is_empty() {
            return Err(self.err("empty character literal"));
        }
        if bytes.len() == 1 {
            return Ok(bytes[0] as i32);
        }
        let mut value = 0i32;
        for (i, b) in bytes.iter().enumerate() {
            value |= (*b as i32) << (8 * i);
        }
        Ok(value)
    }

    fn escape(&mut self, in_char: bool) -> Result<char, LangError> {
        let Some(c) = self.bump() else {
            return Err(self.err("unterminated escape"));
        };
        Ok(match c {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            'u' => self.hex_char(4)?,
            'U' => self.hex_char(6)?,
            d if d.is_ascii_hexdigit() => {
                let second = self
                    .bump()
                    .ok_or_else(|| self.err("truncated hex escape"))?;
                if !second.is_ascii_hexdigit() {
                    return Err(self.err("truncated hex escape"));
                }
                let text = format!("{d}{second}");
                let v = u8::from_str_radix(&text, 16).map_err(|_| self.err("bad hex escape"))?;
                v as char
            }
            _ if in_char => return Err(self.err(format!("unknown escape \\{c}"))),
            _ => return Err(self.err(format!("unknown escape \\{c}"))),
        })
    }

    fn hex_char(&mut self, digits: usize) -> Result<char, LangError> {
        let mut text = String::new();
        for _ in 0..digits {
            let Some(c) = self.bump() else {
                return Err(self.err("truncated unicode escape"));
            };
            if !c.is_ascii_hexdigit() {
                return Err(self.err("truncated unicode escape"));
            }
            text.push(c);
        }
        let v = u32::from_str_radix(&text, 16).map_err(|_| self.err("bad unicode escape"))?;
        if (0xD800..=0xDFFF).contains(&v) || v > 0x10FFFF {
            return Err(self.err("invalid unicode escape"));
        }
        char::from_u32(v).ok_or_else(|| self.err("invalid unicode escape"))
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_cont(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
