//! Application errors carry a short code and a safe message: no statement
//! text, no amounts, no full account numbers.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppError {
    pub code: &'static str,
    pub message: String,
}

impl AppError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "column={}: {}", self.code, self.message)
    }
}

impl std::error::Error for AppError {}

impl From<accounting_kernel::v2::Error> for AppError {
    fn from(err: accounting_kernel::v2::Error) -> Self {
        Self::new("kernel", format!("code={}", err.code.as_str()))
    }
}

impl From<monarch_adapter::ImportError> for AppError {
    fn from(err: monarch_adapter::ImportError) -> Self {
        let code = match &err {
            monarch_adapter::ImportError::UnmappedAccounts(_) => "account",
            _ => "import",
        };
        Self::new(code, err.to_string())
    }
}

impl From<statement_adapter::ImportError> for AppError {
    fn from(err: statement_adapter::ImportError) -> Self {
        Self::new("import", err.to_string())
    }
}
