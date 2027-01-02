use super::helpers::*;
use super::*;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::diagnostics::parse_latex_diagnostic_with_fallback;
use crate::i18n::tr;
use crate::pdf_preview::PdfPreviewMsg;
use crate::safe_send::SafeSender;
use relm4::adw::prelude::*;
use relm4::{ComponentController, ComponentSender};
use rutex_compiler::{CompileError, CompileOptions, compile_with_latexmk};

pub(super) struct CompileFinished {
    pub(super) generation: u64,
    pub(super) success: bool,
    pub(super) cancelled: bool,
    pub(super) message: String,
    pub(super) pdf_path: Option<PathBuf>,
}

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

    pub(super) fn handle_compile_request(
        &mut self,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let Some(source_file) = self.current_file.clone() else {
            self.compile_after_save = true;
            self.status_text = tr("Save file before compiling…");
            sender.send_or_ignore(AppMsg::SaveAsDialog);
            return;
        };

        if self.is_compiling {
            if let Some(cancel) = self.compile_cancel.clone() {
                cancel.cancel();
                self.status_text = tr("Cancelling compilation…");
            }
            return;
        }

        if self.is_dirty {
            let request = ExplicitSaveRequest {
                path: source_file,
                remember_recent: false,
                pending_action: None,
                compile_after_save: true,
                push_after_save: None,
            };
            let _ = self.request_explicit_save(request, sender, root);
            return;
        }
        if let Some(changed) = self.external_changed_path_for(&source_file) {
            self.show_external_conflict(changed, ExternalConflictIntent::Review, sender, root);
            return;
        }
        let target = self.compile_target_for(&source_file);
        self.start_compile(target, sender);
    }

    pub(super) fn handle_compile_finished(
        &mut self,
        finished: CompileFinished,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        let CompileFinished {
            generation,
            success,
            cancelled,
            message,
            pdf_path,
        } = finished;
        if generation != self.compile_gen {
            return;
        }
        self.is_compiling = false;
        self.compile_cancel = None;
        self.primary_menu.set_compiling(false);
        self.status_text = if cancelled {
            tr("Compilation cancelled")
        } else if success {
            message.clone()
        } else {
            tr("Compilation failed")
        };
        if self.log_buffer.char_count() > 0 {
            self.append_log(&format!("\n{message}\n"), false);
        } else {
            self.append_log(&format!("{message}\n"), false);
        }

        if !success && !cancelled {
            self.show_log();
            self.show_toast(&self.status_text.clone());
        }

        if let Some(pdf_path) = pdf_path {
            self.pdf_preview.emit(PdfPreviewMsg::Load(pdf_path));
        }
        if !cancelled {
            self.set_pdf_stale(!success || self.is_dirty);
        }

        // Notify via GNOME / Notification portal when the window is unfocused.
        if !root.is_active() && !cancelled {
            let title = if success {
                tr("Compilation Succeeded")
            } else {
                tr("Compilation Failed")
            };
            let notification = gio::Notification::new(&title);
            notification.set_body(Some(&self.status_text));
            let icon = gio::ThemedIcon::new(if success {
                "emblem-ok-symbolic"
            } else {
                "dialog-error-symbolic"
            });
            notification.set_icon(&icon);
            relm4::main_adw_application().send_notification(Some("compile-status"), &notification);
        }

        if self.source_control_visible && !self.git_busy {
            self.schedule_git_refresh(sender);
        }
        if self.is_dirty {
            sender.send_or_ignore(AppMsg::ScheduleAutoSave);
        }
    }
}
