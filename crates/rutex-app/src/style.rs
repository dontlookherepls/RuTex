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
    padding: 4px 10px;
}

.rutex-bottom-bar button {
    min-height: 24px;
    min-width: 24px;
    padding: 2px 6px;
}

.git-pill {
    min-height: 24px;
    padding: 1px 10px 1px 9px;
    border-radius: 9px;
    border: 1px solid alpha(@borders, 0.95);
    background-color: alpha(@window_fg_color, 0.06);
    color: @window_fg_color;
    box-shadow: inset 0 1px alpha(white, 0.05);
    transition: background-color 140ms ease, border-color 140ms ease, box-shadow 140ms ease;
}

.git-pill:hover {
    background-color: alpha(@window_fg_color, 0.11);
}

.git-pill:checked {
    background-color: alpha(@accent_bg_color, 0.20);
    border-color: alpha(@accent_bg_color, 0.85);
    color: @accent_color;
    box-shadow: 0 0 0 1px alpha(@accent_bg_color, 0.20);
}

.git-pill-label {
    font-size: 0.80em;
    font-weight: 700;
    letter-spacing: 0.02em;
}

.bottom-bar-separator {
    opacity: 0.35;
    font-weight: 300;
    margin: 0 1px;
}

.log-droplet {
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border-radius: 14px;
    border: 1px solid alpha(@borders, 0.95);
    box-shadow: 0 14px 36px alpha(black, 0.30), 0 3px 10px alpha(black, 0.16);
    transform-origin: bottom right;
}

.log-droplet .log-header {
    background-color: alpha(@headerbar_bg_color, 0.75);
    border-bottom: 1px solid alpha(@borders, 0.65);
    border-radius: 14px 14px 0 0;
}

.log-droplet .log-dots {
    color: alpha(@popover_fg_color, 0.38);
    font-size: 0.64em;
    letter-spacing: 1px;
}

.log-droplet .log-title {
    color: @popover_fg_color;
    font-size: 0.88em;
    font-weight: 600;
}

.log-droplet .log-header image {
    color: alpha(@popover_fg_color, 0.65);
}

.log-droplet .terminal-close {
    min-height: 22px;
    min-width: 22px;
    padding: 2px;
    color: alpha(@popover_fg_color, 0.55);
    transition: color 140ms ease, background-color 140ms ease;
}

.log-droplet .terminal-close:hover {
    color: @popover_fg_color;
    background-color: alpha(@popover_fg_color, 0.10);
}

.log-droplet .terminal-view,
.log-droplet .terminal-view text {
    background-color: transparent;
    color: @popover_fg_color;
    font-family: monospace;
    font-size: 0.88em;
}

.log-droplet .terminal-view selection {
    background-color: alpha(@accent_bg_color, 0.45);
    color: @popover_fg_color;
}

.log-droplet scrolledwindow {
    background-color: transparent;
}

.log-droplet scrollbar slider {
    background-color: alpha(@popover_fg_color, 0.18);
    border-radius: 999px;
    min-width: 6px;
}

.log-droplet scrollbar slider:hover {
    background-color: alpha(@popover_fg_color, 0.32);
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
    border-radius: 18px 18px 18px 8px;
    border: 1px solid alpha(@borders, 0.95);
    box-shadow: 0 18px 44px alpha(black, 0.34), 0 4px 12px alpha(black, 0.18);
    transform-origin: bottom left;
}

.git-droplet {
    border-radius: 10px 10px 10px 4px;
}

.rutex-sidebar {
    background-color: @sidebar_bg_color;
    color: @sidebar_fg_color;
}

.rutex-sidebar-header {
    padding: 8px 8px 6px 12px;
    background-color: alpha(@window_fg_color, 0.025);
    border-bottom: 1px solid alpha(@borders, 0.45);
}

.rutex-sidebar-header button {
    min-height: 26px;
    min-width: 26px;
    padding: 2px;
}

.file-tree-path {
    font-weight: 600;
    font-size: 0.88em;
    color: alpha(@sidebar_fg_color, 0.92);
}

.file-tree-search {
    margin: 6px 8px 2px 8px;
    min-height: 28px;
    border-radius: 7px;
    background-color: alpha(@sidebar_fg_color, 0.05);
    border: 1px solid alpha(@borders, 0.45);
    font-size: 0.88em;
}

.file-tree-search:focus-within {
    border-color: alpha(@accent_bg_color, 0.75);
    box-shadow: 0 0 0 2px alpha(@accent_bg_color, 0.16);
}

.file-tree-row {
    min-height: 28px;
    padding: 0;
    border-radius: 6px;
    background-color: transparent;
    transition: background-color 150ms ease;
}

.file-tree-row:hover {
    background-color: alpha(@sidebar_fg_color, 0.08);
}

.file-tree-folder .file-tree-label {
    font-weight: 600;
}

.file-tree-label {
    font-size: 0.90em;
}

.file-tree-active {
    background-color: alpha(@accent_bg_color, 0.17);
    font-weight: 600;
}

.file-tree-active:hover {
    background-color: alpha(@accent_bg_color, 0.22);
}

.file-tree-folder-icon {
    color: @accent_color;
    opacity: 0.92;
}

.file-tree-icon {
    color: alpha(@sidebar_fg_color, 0.72);
}

.sidebar-resize-handle {
    min-width: 5px;
    background-color: alpha(@borders, 0.45);
    transition: background-color 140ms ease;
}

.sidebar-resize-handle:hover,
.sidebar-resize-handle.sidebar-resize-dragging {
    background-color: alpha(@accent_bg_color, 0.55);
}

.file-tree-footer {
    padding: 4px 10px;
    border-top: 1px solid alpha(@borders, 0.45);
    background-color: alpha(@window_fg_color, 0.02);
}

paned > separator {
    background-color: transparent;
    min-width: 6px;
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

.rutex-editor textview.smooth-caret {
    caret-color: transparent;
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
