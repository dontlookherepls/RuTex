use super::helpers::*;
use super::*;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::diagnostics::parse_latex_diagnostic_with_fallback;
use crate::i18n::tr;
use relm4::ComponentSender;
use relm4::adw::prelude::*;
use rutex_compiler::{CompileError, CompileOptions, compile_with_latexmk};

fn describe_compile_error(err: &CompileError) -> String {
    match err {
        CompileError::MissingInput(path) => {
            format!("{}: {}", tr("Input file not found"), path.display())
        }
        CompileError::Spawn(err) if err.kind() == std::io::ErrorKind::NotFound => {
            tr("latexmk is not installed or not available on PATH.")
        }
        CompileError::Spawn(err) => format!("{}: {err}", tr("Failed to start latexmk")),
        CompileError::Read(err) => format!("{}: {err}", tr("Failed to read latexmk output")),
        CompileError::Finalize(detail) => {
            format!("{}: {}", tr("Failed to finalize build output"), detail)
        }
    }
}

impl App {
    pub(super) fn append_log(&self, text: &str, mark_diagnostics: bool) {
        let insert_offset = self.log_buffer.end_iter().offset();
        let mut end = self.log_buffer.end_iter();
        self.log_buffer.insert(&mut end, text);

        if mark_diagnostics {
            let mut line_start = self.log_buffer.iter_at_offset(insert_offset);
            let insert_end = self.log_buffer.end_iter();
            while line_start < insert_end {
                let mut line_end = line_start;
                if !line_end.forward_to_line_end() {
                    break;
                }
                let line = self.log_buffer.text(&line_start, &line_end, true);
                let fallback = self.compile_master.as_ref().or(self.current_file.as_ref());
                if parse_latex_diagnostic_with_fallback(&line, fallback).is_some() {
                    self.log_buffer
                        .apply_tag_by_name("diagnostic", &line_start, &line_end);
                }
                if !line_start.forward_line() {
                    break;
                }
            }
        }

        // Build logs can be very long. Trim the oldest output so RAM use stays
        // bounded while the most recent diagnostics remain visible.
        let count = self.log_buffer.char_count();
        if count > MAX_LOG_CHARS {
            let excess = count - MAX_LOG_CHARS;
            let mut start = self.log_buffer.start_iter();
            let mut trim_end = self.log_buffer.start_iter();
            trim_end.forward_chars(excess);
            self.log_buffer.delete(&mut start, &mut trim_end);
        }

        let end = self.log_buffer.end_iter();
        self.log_buffer.move_mark(&self.log_end_mark, &end);
        if self.log_visible {
            self.log_view.scroll_mark_onscreen(&self.log_end_mark);
        }
    }

    pub(super) fn start_compile(&mut self, tex_file: PathBuf, sender: &ComponentSender<Self>) {
        self.compile_gen = self.compile_gen.wrapping_add(1);
        let generation = self.compile_gen;
        self.is_compiling = true;
        self.compile_master = Some(tex_file.clone());
        self.primary_menu.set_compiling(true);
        let cancel = CompileCancel::new();
        self.compile_cancel = Some(cancel.clone());
        self.status_text = tr("Compiling with latexmk…");
        self.log_buffer.set_text("");

        let options = CompileOptions::new(tex_file);
        sender.command(move |out, _shutdown| async move {
            let mut chunk = String::new();
            let mut last_flush = Instant::now();
            let flush_interval = Duration::from_millis(LOG_FLUSH_INTERVAL_MS);

            let result = compile_with_latexmk(&options, &cancel, |line| {
                chunk.push_str(line);
                chunk.push('\n');
                if chunk.len() >= LOG_FLUSH_MAX_BYTES || last_flush.elapsed() >= flush_interval {
                    let text = std::mem::take(&mut chunk);
                    let _ = out.send(AppCmdMsg::CompileLogChunk { generation, text });
                    last_flush = Instant::now();
                }
            })
            .await;

            if !chunk.is_empty() {
                let _ = out.send(AppCmdMsg::CompileLogChunk {
                    generation,
                    text: chunk,
                });
            }

            let finished = match result {
                Ok(res) if res.cancelled => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    cancelled: true,
                    message: tr("Compilation cancelled"),
                    pdf_path: None,
                },
                Ok(res) if res.timed_out => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    cancelled: false,
                    message: tr("Compilation timed out"),
                    pdf_path: None,
                },
                Ok(res) if res.success => AppCmdMsg::CompileFinished {
                    generation,
                    success: true,
                    cancelled: false,
                    message: tr("Compilation succeeded"),
                    pdf_path: res.pdf_path,
                },
                Ok(res) => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    cancelled: false,
                    message: format!("{} {:?}", tr("latexmk failed (exit code)"), res.exit_code),
                    pdf_path: None,
                },
                Err(err) => AppCmdMsg::CompileFinished {
                    generation,
                    success: false,
                    cancelled: false,
                    message: describe_compile_error(&err),
                    pdf_path: None,
                },
            };
            let _ = out.send(finished);
        });
    }

    pub(super) fn show_log(&mut self) {
        self.log_visible = true;
        if let Some(overlay) = &self.main_overlay {
            update_log_panel_size(overlay, &self.log_droplet);
        }
        self.log_view.scroll_mark_onscreen(&self.log_end_mark);
        animate_revealer(&self.log_revealer, true);
    }

    pub(super) fn hide_log(&mut self) {
        if !self.log_visible {
            return;
        }
        self.log_visible = false;
        animate_revealer(&self.log_revealer, false);
    }
}
