mod compile;
mod component;
mod dialogs;
mod files;
mod git;
pub(crate) mod helpers;
mod synctex_actions;
mod writer;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use relm4::Controller;
use relm4::adw;
use relm4::gtk::{self, gio, glib};

use crate::diagnostics::Diagnostic;
use crate::file_load::PendingFileLoad;
use crate::file_tree::FileTree;
use crate::find_bar::FindBar;
use crate::latex_completion::LatexCompletionController;
use crate::menu::PrimaryMenu;
use crate::outline::{Outline, parse_outline};
use crate::pdf_preview::{PdfPreview, PdfPreviewOutput};
use crate::project_index::ProjectIndex;
use crate::recovery;
use crate::selection_toolbar::SelectionToolbarHandle;
use crate::settings::SettingsStore;
use crate::settings_dialog::ModalHost;
use crate::source_control::{GitConnectRequest, SourceControl};
use crate::spellcheck::{PersonalDictionary, SpellOptions, SpellcheckController};
use crate::synctex::{SyncTexCancel, SyncTexEdit, SyncTexView};
use crate::wrap_width::WrapWidthQuantizer;
use rutex_compiler::CompileCancel;
use rutex_git::{GitAuth, GitCancel, GitError, GitStatus};
use writer::{WriteOutcome, WriteWorker};

pub(crate) const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const PANEL_SHOW_MS: u32 = 180;
const PANEL_HIDE_MS: u32 = 140;
const SIDEBAR_TRANSITION_MS: u64 = 240;
const OPEN_LOADING_DELAY_MS: u64 = 300;
const LOG_FLUSH_INTERVAL_MS: u64 = 40;
const LOG_FLUSH_MAX_BYTES: usize = 4096;
const AUTO_SAVE_DELAY_MS: u64 = 900;
const WORD_COUNT_DEBOUNCE_MS: u64 = 260;
const MAX_LOG_CHARS: i32 = 200_000;
const FILE_LOAD_MAX_STEPS_PER_TICK: usize = 16;
const FILE_LOAD_TICK_BUDGET_MS: u64 = 6;
const PANED_HANDLE_WIDTH: i32 = 6;

const SAMPLE_DOCUMENT: &str = r#"\documentclass{article}
\usepackage[utf8]{inputenc}

\title{Welcome to RuTex}
\author{Your Name}

\begin{document}
\maketitle

\section{Introduction}
Start editing your LaTeX document here and press \textbf{Compile} to run \texttt{latexmk}.

\end{document}
"#;

struct LoadingDialog {
    dialog: adw::Dialog,
}

#[derive(Debug, Clone)]
pub(crate) enum PendingAction {
    OpenDialog,
    OpenFile(PathBuf),
    CloseWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivePane {
    Editor,
    Pdf,
}

struct PendingPush {
    message: String,
    paths: Option<Vec<PathBuf>>,
}

struct PendingExplicitSave {
    revision: u64,
    remember_recent: bool,
    pending_action: Option<PendingAction>,
    compile_after_save: bool,
    push_after_save: Option<PendingPush>,
}

enum PendingSaveKind {
    Explicit(PendingExplicitSave),
    AutoSave,
    Recovery { revision: u64, notify_status: bool },
}

pub(crate) struct App {
    buffer: sourceview5::Buffer,
    source_view: Option<sourceview5::View>,
    find_bar: Option<FindBar>,
    selection_toolbar: Option<SelectionToolbarHandle>,
    spellcheck: Option<SpellcheckController>,
    latex_completion: Option<LatexCompletionController>,
    personal_dictionary: Rc<RefCell<PersonalDictionary>>,
    active_pane: ActivePane,
    log_buffer: gtk::TextBuffer,
    log_end_mark: gtk::TextMark,
    log_view: gtk::TextView,
    log_droplet: gtk::Box,
    caret_layer: gtk::Fixed,
    file_tree: FileTree,
    outline: Outline,
    outline_visible: bool,
    outline_source: Option<glib::SourceId>,
    project_index: Rc<RefCell<ProjectIndex>>,
    project_index_generation: u64,
    project_index_cancel: Option<Arc<AtomicBool>>,
    project_index_source: Option<glib::SourceId>,
    pdf_preview: Controller<PdfPreview>,
    current_file: Option<PathBuf>,
    file_mtime: Option<SystemTime>,
    is_dirty: bool,
    close_dirty: Rc<Cell<bool>>,
    allow_close: Rc<Cell<bool>>,
    is_compiling: bool,
    compile_gen: u64,
    status_text: String,
    word_count_text: String,
    word_count_source: Option<glib::SourceId>,
    pdf_page_count: usize,
    cursor_line: usize,
    cursor_col: usize,
    sidebar_visible: bool,
    sidebar_stack: adw::ViewStack,
    sidebar_split_view: Option<adw::OverlaySplitView>,
    sidebar_transition_source: Option<glib::SourceId>,
    sidebar_transition_gen: u64,
    sidebar_syncing: Rc<Cell<bool>>,
    main_overlay: Option<gtk::Overlay>,
    toast_overlay: Option<adw::ToastOverlay>,
    toast_generation: Rc<Cell<u64>>,
    word_wrap: bool,
    wrap_width: Option<WrapWidthQuantizer>,
    dark_editor: bool,
    match_theme: bool,
    compile_on_save: bool,
    spell_options: SpellOptions,
    settings: SettingsStore,
    primary_menu: PrimaryMenu,
    word_wrap_action: gio::SimpleAction,
    dark_editor_action: gio::SimpleAction,
    match_theme_action: gio::SimpleAction,
    log_visible: bool,
    log_revealer: gtk::Revealer,
    compile_after_save: bool,
    compile_cancel: Option<CompileCancel>,
    write_worker: Rc<RefCell<WriteWorker>>,
    pending_saves: HashMap<u64, PendingSaveKind>,
    content_revision: Rc<Cell<u64>>,
    auto_save_in_flight: bool,
    auto_save_source: Option<glib::SourceId>,
    pending_jump: Option<Diagnostic>,
    restore_cursor_for: Option<(PathBuf, usize, usize)>,
    pending_action: Option<PendingAction>,
    open_generation: u64,
    pending_open: Option<u64>,
    file_loader: Option<PendingFileLoad>,
    file_load_restore_highlighting: Option<bool>,
    loading_dialog: Option<LoadingDialog>,
    file_dialog: Option<gtk::FileDialog>,
    modal_host: ModalHost,
    about_dialog: Option<adw::AboutDialog>,
    shortcuts_dialog: Option<adw::PreferencesDialog>,
    source_control: SourceControl,
    source_control_visible: bool,
    git_busy: bool,
    git_cancel: Option<GitCancel>,
    git_refresh_cancel: Option<GitCancel>,
    git_auth: Option<GitAuth>,
    git_status: GitStatus,
    git_op_gen: u64,
    git_refresh_gen: u64,
    git_debounce_gen: u64,
    git_refresh_source: Option<glib::SourceId>,
    git_refresh_pending: bool,
    git_need_fetch: bool,
    git_preserved_error: Option<String>,
    synctex_generation: u64,
    synctex_cancel: Option<SyncTexCancel>,
    pending_recovery: std::collections::VecDeque<recovery::PendingRecovery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitTaskKind {
    Connect,
    Disconnect,
    Pull,
    Push,
}

impl GitTaskKind {
    fn label(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Disconnect => "disconnect",
            Self::Pull => "pull",
            Self::Push => "push",
        }
    }
}

#[derive(Debug)]
pub(crate) enum AppCmdMsg {
    CompileLogChunk {
        generation: u64,
        text: String,
    },
    CompileFinished {
        generation: u64,
        success: bool,
        cancelled: bool,
        message: String,
        pdf_path: Option<PathBuf>,
    },
    GitRefreshFinished {
        generation: u64,
        fetched: bool,
        result: Result<GitStatus, String>,
        warning: Option<String>,
    },
    GitOpFinished {
        generation: u64,
        kind: GitTaskKind,
        result: Result<GitStatus, GitError>,
    },
    SyncTexForwardFinished {
        generation: u64,
        pdf_path: PathBuf,
        result: Result<SyncTexView, String>,
    },
    SyncTexInverseFinished {
        generation: u64,
        result: Result<SyncTexEdit, String>,
    },
    RecoveryLoaded {
        content_path: PathBuf,
        original_path: Option<PathBuf>,
        result: Result<String, String>,
    },
}

#[derive(Debug)]
pub(crate) enum AppMsg {
    OpenDialog,
    OpenFolderDialog,
    FileDialogFinished,
    FolderDialogResult(Option<PathBuf>),
    FolderOpened(PathBuf),
    TreeFileClicked(PathBuf),
    ToggleSidebar,
    ToggleOutline,
    OutlineJump(usize),
    ScheduleOutline,
    UpdateOutline,
    ScheduleProjectIndex,
    StartProjectIndex,
    ProjectIndexFinished {
        generation: u64,
        index: ProjectIndex,
    },
    SidebarVisibilityChanged(bool),
    SidebarTransitionSettled(u64),
    OpenRecent(PathBuf),
    OpenLogLine(String),
    StartupRestore,
    RecoveryResponse {
        recover: bool,
        content_path: PathBuf,
        original_path: Option<PathBuf>,
    },
    SyncTexForward,
    SetWordWrap(bool),
    SetDarkEditor(bool),
    SetCompileOnSave(bool),
    SetActivePane(ActivePane),
    ScheduleWordCount,
    WordCount,
    ShowShortcuts,
    DroppedPaths(Vec<PathBuf>),
    ScheduleAutoSave,
    AutoSave,
    ShowSettings,
    DismissModals,
    EditorThemeChanged,
    CursorMoved(usize, usize),
    FileOpened(PathBuf),
    FileLoadTick(u64),
    ShowLoading(u64, PathBuf),
    Save,
    ShowFind,
    SaveAsDialog,
    SaveAsCancelled,
    FileSaved(PathBuf),
    WriteFinished(WriteOutcome),
    ModifiedChanged(bool),
    CloseRequested,
    UnsavedResponse {
        action: PendingAction,
        choice: String,
    },
    Compile,
    ToggleLog,
    EscapePressed,
    OpenPdfExternal,
    ShowPdfInFolder,
    ReloadPdf,
    SetThemeMatch(bool),
    SetSpellCheck(bool),
    SetSpellItalian(bool),
    SetSpellEnglish(bool),
    ShowPersonalDictionary,
    RemovePersonalWord(String),
    PersonalDictionaryChanged(String),
    SpellDictionaryError(String),
    PdfPreviewOutput(PdfPreviewOutput),
    ToggleSourceControl,
    ShowAbout,
    GitConnectRequested,
    GitConnectConfirmed(GitConnectRequest),
    GitDisconnectRequested,
    GitDisconnectConfirmed,
    GitPullRequested,
    GitPushRequested,
    GitPushConfirmed {
        message: String,
        paths: Option<Vec<PathBuf>>,
    },
    GitRefreshRequested,
    GitCancelRequested,
    GitFileClicked(PathBuf),
    GitDebouncedRefresh(u64),
}
