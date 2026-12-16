// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `--name value` options and `--name` switches, nothing more.

use crate::error::{Result, usage};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug)]
pub struct Args {
    values: HashMap<&'static str, String>,
    switches: Vec<&'static str>,
}

impl Args {
    /// Reads `args`: every option of `options` takes a value, every one of `switches` does not; given
    /// twice, the last value counts (as in the script).
    pub fn parse(args: &[String], options: &[&'static str], switches: &[&'static str]) -> Result<Self> {
        let mut out = Self {
            values: HashMap::new(),
            switches: Vec::new(),
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if let Some(&name) = options.iter().find(|o| *o == arg) {
                let value = args.next().ok_or_else(|| usage(format!("{name} needs a value")))?;
                out.values.insert(name, value.clone());
            } else if let Some(&name) = switches.iter().find(|s| *s == arg) {
                out.switches.push(name);
            } else {
                return Err(usage(format!("unknown argument {arg}")));
            }
        }
        Ok(out)
    }

    /// The value; an empty one counts as not given.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str).filter(|v| !v.is_empty())
    }

    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.get(name).map(PathBuf::from)
    }

    pub fn require(&self, name: &str) -> Result<&str> {
        self.get(name).ok_or_else(|| usage(format!("{name} is required")))
    }

    pub fn has(&self, switch: &str) -> bool {
        self.switches.contains(&switch)
    }
}
