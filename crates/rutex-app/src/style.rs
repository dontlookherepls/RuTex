use relm4::gtk::{self, gdk};

const APP_CSS: &str = r#"
headerbar {
    border-bottom: 1px solid alpha(@borders, 0.85);
    box-shadow: 0 2px 10px alpha(black, 0.12);
}

.rutex-bottom-bar {
    border-top: 1px solid alpha(@borders, 0.95);
    background-color: @headerbar_bg_color;
    box-shadow: 0 -2px 10px alpha(black, 0.08);
    padding: 3px 8px;
}

.rutex-bottom-bar button {
    min-height: 24px;
    min-width: 24px;
    padding: 2px 6px;
}

.log-droplet {
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border-radius: 18px 18px 6px 18px;
    border: 1px solid alpha(@borders, 0.95);
    box-shadow: 0 16px 40px alpha(black, 0.34), 0 4px 12px alpha(black, 0.20);
    transform-origin: bottom right;
}

.log-droplet-open {
    animation: rutex-droplet-in 280ms cubic-bezier(0.16, 1, 0.3, 1) forwards;
}

.log-droplet-closing {
    animation: rutex-droplet-out 200ms cubic-bezier(0.4, 0, 0.2, 1) forwards;
}

@keyframes rutex-droplet-in {
    0% {
        opacity: 0;
        transform: scale(0.92) translateY(14px);
    }
    100% {
        opacity: 1;
        transform: scale(1) translateY(0);
    }
}

@keyframes rutex-droplet-out {
    0% {
        opacity: 1;
        transform: scale(1) translateY(0);
    }
    100% {
        opacity: 0;
        transform: scale(0.94) translateY(10px);
    }
}

.pdf-zoom-overlay {
    padding: 3px;
    border-radius: 999px;
    background-color: alpha(@headerbar_bg_color, 0.92);
    border: 1px solid alpha(@borders, 0.9);
    box-shadow: 0 4px 16px alpha(black, 0.26), 0 1px 4px alpha(black, 0.14);
    opacity: 0.62;
    transition: opacity 180ms ease, box-shadow 180ms ease;
}

.pdf-zoom-overlay:hover {
    opacity: 1;
    box-shadow: 0 6px 20px alpha(black, 0.32), 0 2px 6px alpha(black, 0.18);
}

.folder-droplet {
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border-radius: 8px 18px 18px 18px;
    border: 1px solid alpha(@borders, 0.95);
    box-shadow: 0 18px 44px alpha(black, 0.34), 0 4px 12px alpha(black, 0.18);
    transform-origin: top left;
}

.folder-droplet-open {
    animation: rutex-folder-in 280ms cubic-bezier(0.16, 1, 0.3, 1) forwards;
}

.folder-droplet-closing {
    animation: rutex-folder-out 200ms cubic-bezier(0.4, 0, 0.2, 1) forwards;
}

@keyframes rutex-folder-in {
    0% {
        opacity: 0;
        transform: scale(0.92) translateY(-14px);
    }
    100% {
        opacity: 1;
        transform: scale(1) translateY(0);
    }
}

@keyframes rutex-folder-out {
    0% {
        opacity: 1;
        transform: scale(1) translateY(0);
    }
    100% {
        opacity: 0;
        transform: scale(0.94) translateY(-10px);
    }
}

.rutex-sidebar {
    background-color: @sidebar_bg_color;
    color: @sidebar_fg_color;
    border-right: 1px solid alpha(@borders, 0.9);
}

.rutex-sidebar-header {
    padding: 12px 10px 8px 14px;
    background-color: alpha(@window_fg_color, 0.03);
    border-bottom: 1px solid alpha(@borders, 0.55);
}

.rutex-sidebar-header button {
    min-height: 28px;
    min-width: 28px;
    padding: 2px;
}

.file-tree-search {
    margin: 8px 10px 4px 10px;
    min-height: 30px;
    border-radius: 8px;
    background-color: alpha(@window_fg_color, 0.05);
    border: 1px solid alpha(@borders, 0.5);
}

.file-tree-search:focus-within {
    border-color: alpha(@accent_bg_color, 0.75);
    box-shadow: 0 0 0 2px alpha(@accent_bg_color, 0.18);
}

.file-tree-row {
    min-height: 30px;
    padding: 3px 8px;
    border-radius: 8px;
    border-left: 2px solid transparent;
    transition: background-color 140ms ease, border-color 140ms ease;
}

.file-tree-row:hover {
    background-color: alpha(@window_fg_color, 0.075);
}

.file-tree-folder {
    font-weight: 500;
}

.file-tree-active {
    background-color: alpha(@accent_bg_color, 0.14);
    border-left: 2px solid @accent_bg_color;
    font-weight: 600;
}

.file-tree-active:hover {
    background-color: alpha(@accent_bg_color, 0.20);
}

.file-tree-badge {
    font-size: 0.70em;
    font-weight: 700;
    letter-spacing: 0.03em;
    padding: 1px 6px;
    border-radius: 999px;
    background-color: alpha(@window_fg_color, 0.08);
    color: alpha(@window_fg_color, 0.72);
}

.file-tree-badge-tex {
    background-color: alpha(@accent_bg_color, 0.18);
    color: @accent_color;
}

.file-tree-badge-pdf {
    background-color: alpha(@error_bg_color, 0.16);
    color: @error_color;
}

.file-tree-badge-bib {
    background-color: alpha(@warning_bg_color, 0.18);
    color: @warning_color;
}

.file-tree-footer {
    padding: 6px 12px;
    border-top: 1px solid alpha(@borders, 0.55);
    background-color: alpha(@window_fg_color, 0.025);
}

.file-tree-chevron {
    transition: transform 180ms cubic-bezier(0.22, 1, 0.36, 1);
    opacity: 0.8;
}

.file-tree-chevron.expanded {
    transform: rotate(90deg);
}

.file-tree-icon {
    opacity: 0.92;
}

paned > separator {
    background-color: transparent;
    min-width: 8px;
    transition: background-color 160ms ease;
}

paned > separator:hover {
    background-color: alpha(@accent_bg_color, 0.28);
    border-radius: 4px;
}

.rutex-pane {
    border-radius: 10px;
    border: 1.5px solid alpha(@borders, 0.95);
    box-shadow: 0 4px 12px alpha(black, 0.16), 0 1px 3px alpha(black, 0.10);
    transition: border-color 160ms ease, box-shadow 160ms ease;
}

.rutex-pane:focus-within {
    border-color: @accent_bg_color;
    box-shadow: 0 0 0 2.5px alpha(@accent_bg_color, 0.30), 0 6px 20px alpha(black, 0.20);
}

.rutex-editor-beige {
    background-color: #f5efe2;
}

.rutex-editor-beige textview,
.rutex-editor-beige textview text {
    background-color: #f5efe2;
    color: #2c2620;
    caret-color: #2c2620;
}

.rutex-editor-beige textview selection {
    background-color: #dfd2b8;
    color: #1f1a15;
}

.git-panel-body {
    padding: 10px 12px 12px 12px;
}

.git-remote-row {
    padding: 2px 2px 0 4px;
}

.git-remote-url {
    font-size: 0.86em;
}

.git-disconnect-btn {
    min-height: 24px;
    padding: 2px 8px;
    font-size: 0.84em;
}

.git-hint-label {
    font-size: 0.9em;
}

.git-status-label {
    font-size: 0.88em;
}

.git-status-success {
    color: @success_color;
}

.git-status-warning {
    color: @warning_color;
}

.git-status-error {
    color: @error_color;
}

.git-status-accent {
    color: @accent_color;
}

.git-status-muted {
    color: alpha(@window_fg_color, 0.65);
}

.git-warning-label {
    font-size: 0.8em;
    color: @warning_color;
}

.git-action-button {
    padding: 8px 10px;
    font-weight: 600;
}

.git-section-title {
    font-size: 0.76em;
    font-weight: 700;
    letter-spacing: 0.07em;
    color: alpha(@window_fg_color, 0.65);
}

.git-count-badge {
    font-size: 0.75em;
    font-weight: 700;
    padding: 1px 6px;
    border-radius: 999px;
    background-color: alpha(@window_fg_color, 0.10);
}

.git-changes-count {
    font-size: 0.84em;
    color: alpha(@window_fg_color, 0.65);
}

.git-change-row {
    min-height: 30px;
    padding: 3px 8px;
    border-radius: 8px;
}

.git-change-row:hover {
    background-color: alpha(@window_fg_color, 0.075);
}

.git-change-badge {
    font-family: monospace;
    font-size: 0.86em;
    font-weight: 700;
    padding: 0 4px;
}

.git-change-m {
    color: @warning_color;
}

.git-change-a {
    color: @success_color;
}

.git-change-d,
.git-change-conflict {
    color: @error_color;
}

.git-change-r {
    color: @accent_color;
}
"#;

pub fn load_app_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(APP_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}
