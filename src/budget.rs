//! Allowances: a tree of spending limits. A child draws from its own limit
//! and from every ancestor's, so a sub-task can never outspend its parent.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exceeded {
    pub what: &'static str,
    pub limit: u64,
    pub used: u64,
}

impl fmt::Display for Exceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.used > self.limit {
            write!(
                f,
                "{} allowance exceeded: used {} of {}",
                self.what, self.used, self.limit
            )
        } else {
            write!(f, "{} allowance used up: limit {}", self.what, self.limit)
        }
    }
}

impl std::error::Error for Exceeded {}

struct Inner {
    parent: Option<Budget>,
    max_tokens: Option<u64>,
    max_tool_calls: Option<u64>,
    tokens: AtomicU64,
    tool_calls: AtomicU64,
}

/// A cheaply clonable handle to one node of the allowance tree.
#[derive(Clone)]
pub struct Budget(Arc<Inner>);

impl Budget {
    pub fn unlimited() -> Self {
        Self::new(None, None)
    }

    pub fn new(max_tokens: Option<u64>, max_tool_calls: Option<u64>) -> Self {
        Budget(Arc::new(Inner {
            parent: None,
            max_tokens,
            max_tool_calls,
            tokens: AtomicU64::new(0),
            tool_calls: AtomicU64::new(0),
        }))
    }

    /// A sub-allowance. Its charges also count against `self` and above.
    pub fn child(&self, max_tokens: Option<u64>, max_tool_calls: Option<u64>) -> Self {
        Budget(Arc::new(Inner {
            parent: Some(self.clone()),
            max_tokens,
            max_tool_calls,
            tokens: AtomicU64::new(0),
            tool_calls: AtomicU64::new(0),
        }))
    }

    /// Record tokens already spent. Errors if any limit on the path to the
    /// root is now exceeded; the spend is recorded either way.
    pub fn charge_tokens(&self, n: u64) -> Result<(), Exceeded> {
        let used = self.0.tokens.fetch_add(n, Ordering::SeqCst) + n;
        let own = match self.0.max_tokens {
            Some(limit) if used > limit => Err(Exceeded {
                what: "token",
                limit,
                used,
            }),
            _ => Ok(()),
        };
        let above = match &self.0.parent {
            Some(parent) => parent.charge_tokens(n),
            None => Ok(()),
        };
        own.and(above)
    }

    /// Reserve one tool call. Errors if that would exceed a limit, in which
    /// case nothing is recorded and the caller must not run the tool. The
    /// count therefore never passes the limit, even under concurrency.
    pub fn charge_tool_call(&self) -> Result<(), Exceeded> {
        let counter = &self.0.tool_calls;
        let mut current = counter.load(Ordering::SeqCst);
        loop {
            if let Some(limit) = self.0.max_tool_calls {
                if current >= limit {
                    return Err(Exceeded {
                        what: "tool-call",
                        limit,
                        used: current,
                    });
                }
            }
            match counter.compare_exchange(current, current + 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
        if let Some(parent) = &self.0.parent {
            if let Err(exceeded) = parent.charge_tool_call() {
                counter.fetch_sub(1, Ordering::SeqCst);
                return Err(exceeded);
            }
        }
        Ok(())
    }

    /// True once this allowance's own token or tool-call limit is reached.
    /// Limits further up the tree are not considered.
    pub fn used_up(&self) -> bool {
        self.0
            .max_tokens
            .is_some_and(|limit| self.tokens_used() >= limit)
            || self
                .0
                .max_tool_calls
                .is_some_and(|limit| self.tool_calls_used() >= limit)
    }

    /// The tokens left before the nearest limit, here or further up the
    /// tree. None when nothing limits them.
    pub fn tokens_left(&self) -> Option<u64> {
        let own = self
            .0
            .max_tokens
            .map(|limit| limit.saturating_sub(self.tokens_used()));
        let above = self.0.parent.as_ref().and_then(Budget::tokens_left);
        match (own, above) {
            (Some(own), Some(above)) => Some(own.min(above)),
            (own, above) => own.or(above),
        }
    }

    pub fn tokens_used(&self) -> u64 {
        self.0.tokens.load(Ordering::SeqCst)
    }

    pub fn tool_calls_used(&self) -> u64 {
        self.0.tool_calls.load(Ordering::SeqCst)
    }
}

impl fmt::Debug for Budget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Budget")
            .field("max_tokens", &self.0.max_tokens)
            .field("max_tool_calls", &self.0.max_tool_calls)
            .field("tokens_used", &self.tokens_used())
            .field("tool_calls_used", &self.tool_calls_used())
            .field("has_parent", &self.0.parent.is_some())
            .finish()
    }
}
