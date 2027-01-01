use relm4::gtk::{self, gdk};

const APP_CSS: &str = r#"
headerbar {
    border-bottom: 1px solid alpha(@borders, 0.85);
}

.rutex-bottom-bar {
    border-top: 1px solid alpha(@borders, 0.95);
    background-color: @headerbar_bg_color;
    padding: 4px 10px;
}

.rutex-bottom-bar button {
    min-height: 24px;
    min-width: 24px;
    padding: 2px 6px;
}

.panel-pill {
    min-height: 24px;
    padding: 1px 10px 1px 9px;
    border-radius: 9px;
    border: 1px solid alpha(@borders, 0.95);
    background-color: alpha(@window_fg_color, 0.06);
    color: @window_fg_color;
    transition: background-color 140ms ease, border-color 140ms ease;
}

.panel-pill:hover {
    background-color: alpha(@window_fg_color, 0.11);
}

.panel-pill:checked {
    background-color: alpha(@accent_bg_color, 0.20);
    border-color: alpha(@accent_bg_color, 0.85);
    color: @accent_color;
}

.panel-pill-label {
    font-size: 0.80em;
    font-weight: 700;
    letter-spacing: 0.02em;
}

.git-badge-clean,
.git-badge-modified,
.git-badge-error {
    min-width: 8px;
    min-height: 8px;
    border: 1px solid alpha(@window_bg_color, 0.95);
    border-radius: 9999px;
}

.git-badge-clean {
    background-color: @success_color;
}

.git-badge-modified {
    background-color: @warning_color;
}

.git-badge-error {
    background-color: @error_color;
}

.bottom-bar-separator {
    opacity: 0.35;
    font-weight: 300;
    margin: 0 1px;
}

.rutex-modal-scrim {
    background-color: rgba(0, 0, 0, 0.32);
}

.rutex-modal-card {
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border-radius: 18px;
    border: 1px solid alpha(@borders, 0.95);
}

.rutex-modal-card preferencespage,
.rutex-modal-card scrolledwindow {
    background-color: transparent;
}

.rutex-modal-header {
    padding: 10px 10px 10px 14px;
    background-color: alpha(@headerbar_bg_color, 0.75);
    border-bottom: 1px solid alpha(@borders, 0.65);
}

.rutex-modal-header image {
    color: alpha(@popover_fg_color, 0.65);
}

.rutex-modal-title {
    color: @popover_fg_color;
    font-size: 0.95em;
    font-weight: 600;
}

.rutex-modal-close {
    min-height: 24px;
    min-width: 24px;
    padding: 2px;
    color: alpha(@popover_fg_color, 0.55);
    transition: color 140ms ease, background-color 140ms ease;
}

.rutex-modal-close:hover {
    color: @popover_fg_color;
    background-color: alpha(@popover_fg_color, 0.10);
}

.log-droplet {
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border-radius: 14px;
    border: 1px solid alpha(@borders, 0.95);
}

.log-droplet .log-header {
    background-color: transparent;
    border-bottom: 1px solid alpha(@borders, 0.55);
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
    opacity: 0.62;
    transition: opacity 180ms ease;
}

.pdf-zoom-overlay:hover {
    opacity: 1;
}

.rutex-sidebar {
    background-color: @sidebar_bg_color;
    color: @sidebar_fg_color;
}

.rutex-sidebar-header {
    padding: 10px 10px 8px 12px;
    background-color: transparent;
    border-bottom: 1px solid alpha(@borders, 0.55);
}

.rutex-panel-title {
    font-size: 1em;
    font-weight: 700;
}

.rutex-panel-subtitle {
    font-size: 0.82em;
    color: alpha(@sidebar_fg_color, 0.68);
}

.rutex-sidebar-header button {
    min-height: 28px;
    min-width: 28px;
    padding: 3px;
}

.file-tree-path {
    color: alpha(@sidebar_fg_color, 0.68);
}

.file-tree-search {
    margin: 8px 10px 4px 10px;
    min-height: 32px;
}

.file-tree-row {
    min-height: 32px;
    padding: 0;
    border-radius: 8px;
    background-color: transparent;
    transition: background-color 120ms ease;
}

.file-tree-row:hover {
    background-color: alpha(@sidebar_fg_color, 0.07);
}

.file-tree-folder .file-tree-label {
    font-weight: 600;
}

.file-tree-label {
    font-size: 0.94em;
}

.file-tree-active {
    background-color: alpha(@accent_bg_color, 0.18);
    font-weight: 600;
}

.file-tree-active:hover {
    background-color: alpha(@accent_bg_color, 0.24);
}

.file-tree-active .file-tree-label {
    color: @accent_color;
}

.file-tree-folder-icon {
    color: alpha(@sidebar_fg_color, 0.78);
}

.file-tree-icon {
    color: alpha(@sidebar_fg_color, 0.72);
}

.file-tree-footer {
    padding: 5px 10px;
    border-top: 1px solid alpha(@borders, 0.45);
    background-color: transparent;
}

.rutex-empty-message {
    color: alpha(@sidebar_fg_color, 0.62);
    font-size: 0.86em;
}

paned > separator {
    background-color: transparent;
    background-image: linear-gradient(
        to right,
        transparent 2px,
        alpha(@borders, 0.95) 2px,
        alpha(@borders, 0.95) 3px,
        transparent 3px
    );
    min-width: 6px;
}

paned > separator:hover {
    background-image: linear-gradient(
        to right,
        transparent 2px,
        alpha(@accent_bg_color, 0.6) 2px,
        alpha(@accent_bg_color, 0.6) 3px,
        transparent 3px
    );
}

.rutex-pane {
    border: 2px solid transparent;
    border-radius: 10px;
}

.rutex-pane.pane-active {
    border-color: alpha(@accent_bg_color, 0.95);
}

.rutex-editor-dark {
    background-color: #242424;
}

.rutex-editor-dark textview,
.rutex-editor-dark textview text {
    background-color: #242424;
    color: #f6f5f4;
    caret-color: #f6f5f4;
}

.rutex-editor-dark textview selection {
    background-color: #3584e4;
    color: #ffffff;
}

.rutex-editor textview.smooth-caret,
.rutex-editor-dark textview.smooth-caret {
    caret-color: transparent;
}

.selection-toolbar {
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border-radius: 9px;
    border: 1px solid alpha(@borders, 0.95);
    padding: 3px;
}

.selection-toolbar-popover > contents {
    padding: 0;
    background: transparent;
    border: none;
    box-shadow: none;
}

.selection-toolbar button {
    min-width: 26px;
    min-height: 26px;
    padding: 3px;
    border-radius: 6px;
    color: @popover_fg_color;
}

.selection-toolbar button:hover {
    background-color: alpha(@popover_fg_color, 0.10);
}

.selection-toolbar button:active {
    background-color: alpha(@accent_bg_color, 0.20);
}

.selection-toolbar-glyph {
    font-size: 0.84em;
    font-weight: 700;
}

.selection-toolbar-glyph-italic {
    font-family: serif;
    font-style: italic;
    font-weight: 600;
}

.selection-toolbar-separator {
    min-width: 1px;
    margin: 4px 2px;
    background-color: alpha(@borders, 0.9);
}

.latex-completion-popover > contents {
    padding: 6px;
    border-radius: 14px;
}

.latex-completion-list row {
    min-height: 38px;
    margin: 1px 2px;
    border-radius: 10px;
    transition: background-color 160ms ease, color 160ms ease;
}

.latex-completion-list row:selected {
    background-color: alpha(@accent_bg_color, 0.20);
    color: @accent_color;
}

.latex-completion-list label {
    font-size: 0.98em;
}

.latex-completion-command {
    font-family: monospace;
    font-size: 0.98em;
    font-weight: 600;
}

.find-bar {
    padding: 4px 5px;
    border-radius: 9px;
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border: 1px solid alpha(@accent_bg_color, 0.62);
}

.find-bar entry {
    min-height: 24px;
    border-radius: 6px;
    background-color: alpha(@popover_fg_color, 0.07);
    border: 1px solid alpha(@borders, 0.55);
    font-size: 0.88em;
}

.find-bar entry:focus-within {
    border-color: alpha(@accent_bg_color, 0.85);
}

.find-bar-button {
    min-width: 22px;
    min-height: 22px;
    padding: 2px;
    border-radius: 5px;
    color: alpha(@popover_fg_color, 0.82);
}

.find-bar-button:hover {
    background-color: alpha(@popover_fg_color, 0.10);
}

.find-bar-button:disabled {
    opacity: 0.4;
}

.find-count {
    min-width: 48px;
    font-size: 0.80em;
    color: alpha(@popover_fg_color, 0.68);
}

.git-panel-body {
    padding: 10px 12px 14px 12px;
}

.git-remote-row {
    padding: 9px 10px;
    border-radius: 10px;
    background-color: alpha(@sidebar_fg_color, 0.055);
    border: 1px solid alpha(@borders, 0.55);
}

.git-remote-url {
    font-size: 0.88em;
}

.git-disconnect-btn {
    min-height: 28px;
    padding: 3px 9px;
    border-radius: 8px;
    font-size: 0.86em;
}

.git-status-label {
    font-size: 0.90em;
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
    color: alpha(@sidebar_fg_color, 0.65);
}

.git-warning-label {
    font-size: 0.8em;
    color: @warning_color;
}

.git-action-button {
    min-height: 36px;
    padding: 6px 10px;
    border-radius: 9px;
    font-weight: 600;
}

.git-section-title {
    font-size: 0.78em;
    font-weight: 700;
    letter-spacing: 0.05em;
    color: alpha(@sidebar_fg_color, 0.64);
}

.git-count-badge {
    font-size: 0.76em;
    font-weight: 700;
    padding: 1px 7px;
    border-radius: 999px;
    background-color: alpha(@sidebar_fg_color, 0.10);
}

.git-changes-count {
    font-size: 0.84em;
    color: alpha(@sidebar_fg_color, 0.66);
}

.git-change-row {
    min-height: 32px;
    padding: 4px 8px;
    border-radius: 8px;
    transition: background-color 120ms ease;
}

.git-change-row:hover {
    background-color: alpha(@sidebar_fg_color, 0.07);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_css_avoids_expensive_effects() {
        for line in APP_CSS.lines() {
            if let Some((_, value)) = line.split_once("box-shadow:") {
                assert_eq!(value.trim(), "none;");
            }
            assert!(!line.contains("backdrop-filter"));
        }
    }
}
