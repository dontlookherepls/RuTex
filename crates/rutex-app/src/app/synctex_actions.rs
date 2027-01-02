use super::helpers::*;
use super::*;

use std::fs;
use std::path::Path;

use crate::i18n::tr;
use crate::pdf_preview::PdfPreviewMsg;
use crate::synctex;
use relm4::{ComponentController, ComponentSender};

impl App {
    fn begin_synctex_request(&mut self) -> (u64, synctex::SyncTexCancel) {
        if let Some(cancel) = self.synctex_cancel.take() {
            cancel.cancel();
        }
        self.synctex_generation = self.synctex_generation.wrapping_add(1);
        let cancel = synctex::SyncTexCancel::new();
        self.synctex_cancel = Some(cancel.clone());
        (self.synctex_generation, cancel)
    }

    pub(super) fn cancel_synctex(&mut self) {
        if let Some(cancel) = self.synctex_cancel.take() {
            cancel.cancel();
        }
        self.synctex_generation = self.synctex_generation.wrapping_add(1);
    }

    pub(super) fn start_synctex_forward(&mut self, sender: &ComponentSender<Self>) {
        let Some(source_file) = self.current_file.clone() else {
            self.status_text = tr("Save the document before using SyncTeX");
            return;
        };
        let master_file = self.master_document_for(&source_file);
        let pdf_path = master_file.with_extension("pdf");
        if !pdf_path.is_file() {
            self.status_text = tr("Compile the document before using SyncTeX");
            return;
        }
        let synctex_gz = master_file.with_extension("synctex.gz");
        let synctex_plain = master_file.with_extension("synctex");
        if !synctex_gz.is_file() && !synctex_plain.is_file() {
            self.status_text = tr("No SyncTeX data for this document; recompile it");
            return;
        }
        let pdf_time = fs::metadata(&pdf_path)
            .and_then(|meta| meta.modified())
            .ok();
        let is_older = |source: &Path| {
            fs::metadata(source)
                .and_then(|meta| meta.modified())
                .ok()
                .zip(pdf_time)
                .is_some_and(|(source_time, pdf_time)| pdf_time < source_time)
        };
        if is_older(&master_file) || is_older(&source_file) {
            self.status_text =
                tr("The PDF is older than the source; recompile before using SyncTeX");
            return;
        }
        let (line, column) = cursor_synctex_position(&self.buffer);
        let (generation, cancel) = self.begin_synctex_request();
        let result_pdf = pdf_path.clone();
        sender.spawn_oneshot_command(move || AppCmdMsg::SyncTexForwardFinished {
            generation,
            pdf_path: result_pdf,
            result: synctex::forward_search_cancellable(
                &pdf_path,
                &source_file,
                line,
                column,
                &cancel,
            ),
        });
    }

    pub(super) fn start_inverse_synctex(
        &mut self,
        pdf_path: PathBuf,
        page: usize,
        x: f64,
        y: f64,
        sender: &ComponentSender<Self>,
    ) {
        let (generation, cancel) = self.begin_synctex_request();
        sender.spawn_oneshot_command(move || AppCmdMsg::SyncTexInverseFinished {
            generation,
            result: synctex::inverse_search_cancellable(&pdf_path, page, x, y, &cancel),
        });
    }

    pub(super) fn handle_synctex_forward_finished(
        &mut self,
        generation: u64,
        pdf_path: PathBuf,
        result: Result<synctex::SyncTexView, String>,
    ) {
        if generation != self.synctex_generation {
            return;
        }
        self.synctex_cancel = None;
        let current_pdf = self
            .current_file
            .as_ref()
            .map(|path| self.master_document_for(path).with_extension("pdf"));
        if current_pdf.as_deref() != Some(pdf_path.as_path()) {
            return;
        }
        match result {
            Ok(view) => {
                self.pdf_preview.emit(PdfPreviewMsg::SyncTexForward {
                    path: pdf_path,
                    page: view.page,
                    x: view.x,
                    y: view.y,
                });
            }
            Err(err) => {
                self.set_status_with_toast(format!("{}: {err}", tr("SyncTeX error")));
            }
        }
    }

    pub(super) fn handle_synctex_inverse_finished(
        &mut self,
        generation: u64,
        result: Result<synctex::SyncTexEdit, String>,
        sender: &ComponentSender<Self>,
        root: &adw::ApplicationWindow,
    ) {
        if generation != self.synctex_generation {
            return;
        }
        self.synctex_cancel = None;
        match result {
            Ok(edit) => {
                self.open_diagnostic(
                    Diagnostic {
                        path: edit.input,
                        line: edit.line,
                        column: Some(edit.column),
                    },
                    sender,
                    root,
                );
            }
            Err(err) => {
                self.set_status_with_toast(format!("{}: {err}", tr("SyncTeX error")));
            }
        }
    }
}
