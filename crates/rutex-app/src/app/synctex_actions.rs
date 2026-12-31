use super::helpers::*;
use super::*;

use std::fs;

use crate::i18n::tr;
use crate::synctex;
use relm4::ComponentSender;

impl App {
    pub(super) fn start_synctex_forward(&mut self, sender: &ComponentSender<Self>) {
        let Some(tex_file) = self.current_file.clone() else {
            self.status_text = tr("Save the document before using SyncTeX");
            return;
        };
        let pdf_path = tex_file.with_extension("pdf");
        if !pdf_path.is_file() {
            self.status_text = tr("Compile the document before using SyncTeX");
            return;
        }
        let synctex_gz = tex_file.with_extension("synctex.gz");
        let synctex_plain = tex_file.with_extension("synctex");
        if !synctex_gz.is_file() && !synctex_plain.is_file() {
            self.status_text = tr("No SyncTeX data for this document; recompile it");
            return;
        }
        if let (Ok(pdf_time), Ok(tex_time)) = (
            fs::metadata(&pdf_path).and_then(|meta| meta.modified()),
            fs::metadata(&tex_file).and_then(|meta| meta.modified()),
        ) && pdf_time < tex_time
        {
            self.status_text =
                tr("The PDF is older than the source; recompile before using SyncTeX");
            return;
        }
        let (line, column) = cursor_synctex_position(&self.buffer);
        let result_pdf = pdf_path.clone();
        sender.spawn_oneshot_command(move || AppCmdMsg::SyncTexForwardFinished {
            pdf_path: result_pdf,
            result: synctex::forward_search(&pdf_path, &tex_file, line, column),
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
        sender.spawn_oneshot_command(move || AppCmdMsg::SyncTexInverseFinished {
            result: synctex::inverse_search(&pdf_path, page, x, y),
        });
    }
}
