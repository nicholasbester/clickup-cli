//! Terminal prompts for `setup` and `auth login`, behind a trait so the
//! decisions (when to prompt, what to ask, how to treat empty answers) can be
//! unit-tested with scripted answers instead of a real terminal.
use crate::error::CliError;
use std::io::{self, BufRead, IsTerminal, Write};

pub trait Prompter {
    /// Prompt only when both stdin and stderr are terminals: piped or
    /// redirected runs must never block on (or be confused by) a prompt.
    fn interactive(&self) -> bool;
    /// One line of guidance on stderr.
    fn note(&mut self, message: &str);
    /// Ask with echo. Returns the trimmed answer ("" at EOF).
    fn ask(&mut self, prompt: &str) -> Result<String, CliError>;
    /// Ask without echo (secrets). Returns the trimmed answer.
    fn ask_hidden(&mut self, prompt: &str) -> Result<String, CliError>;
}

/// The real terminal: prompts on stderr, answers from stdin / the TTY.
pub struct TerminalPrompter;

impl Prompter for TerminalPrompter {
    fn interactive(&self) -> bool {
        io::stdin().is_terminal() && io::stderr().is_terminal()
    }

    fn note(&mut self, message: &str) {
        eprintln!("{}", message);
    }

    fn ask(&mut self, prompt: &str) -> Result<String, CliError> {
        eprint!("{}", prompt);
        io::stderr().flush()?;
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        Ok(line.trim().to_string())
    }

    fn ask_hidden(&mut self, prompt: &str) -> Result<String, CliError> {
        eprint!("{}", prompt);
        io::stderr().flush()?;
        // Reads from the terminal with echo off; the value is never printed.
        let value = rpassword::read_password()?;
        Ok(value.trim().to_string())
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::collections::VecDeque;

    /// Scripted answers; records every prompt (and whether it was hidden).
    #[derive(Default)]
    pub struct FakePrompter {
        pub tty: bool,
        pub answers: VecDeque<String>,
        pub asked: Vec<(String, bool)>,
        pub notes: Vec<String>,
    }

    impl FakePrompter {
        pub fn new(tty: bool, answers: &[&str]) -> Self {
            Self {
                tty,
                answers: answers.iter().map(|a| a.to_string()).collect(),
                ..Default::default()
            }
        }
    }

    impl Prompter for FakePrompter {
        fn interactive(&self) -> bool {
            self.tty
        }
        fn note(&mut self, message: &str) {
            self.notes.push(message.to_string());
        }
        fn ask(&mut self, prompt: &str) -> Result<String, CliError> {
            self.asked.push((prompt.to_string(), false));
            Ok(self.answers.pop_front().unwrap_or_default())
        }
        fn ask_hidden(&mut self, prompt: &str) -> Result<String, CliError> {
            self.asked.push((prompt.to_string(), true));
            Ok(self.answers.pop_front().unwrap_or_default())
        }
    }
}
