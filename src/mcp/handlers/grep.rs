//! grep handler: a text search whose hits are grouped by declaration.

use crate::db::Database;
use crate::mcp::types::GrepRequest;
use crate::ops::grep::{GrepQuery, grep};
use crate::ops::{Format, present};

pub fn handle_grep(db: &Database, project_root: &str, req: &GrepRequest) -> Result<String, String> {
    let query = GrepQuery {
        pattern: &req.pattern,
        literal: req.literal.unwrap_or(false),
        ignore_case: req.ignore_case.unwrap_or(false),
        // Without a symbol to narrow, `file` means "search this file".
        path: req
            .path
            .as_deref()
            .or(req.file.as_deref().filter(|_| req.symbol.is_none())),
        symbol: req.symbol.as_deref(),
        hint: req.hint(),
        context: req.context,
        limit: req.limit,
        offset: req.offset,
    };
    present(
        &grep(db, project_root, &query)?,
        Format::from_request(&req.format),
    )
}
