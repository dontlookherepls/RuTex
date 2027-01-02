use relm4::gtk::{self, gdk};

const APP_CSS: &str = r#"
headerbar {
    border-bottom: 1px solid alpha(@borders, 0.85);
}

.rutex-bottom-bar {
    padding: 4px 10px;
}

.rutex-bottom-bar button {
    min-height: 24px;
    min-width: 24px;
    padding: 2px 6px;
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

.pdf-fit-active {
    background-color: alpha(@accent_bg_color, 0.28);
}

.pdf-page-indicator {
    padding: 0 4px;
}

.pdf-page-entry {
    min-width: 42px;
    min-height: 24px;
    padding: 1px 4px;
    border-radius: 8px;
    background-color: transparent;
}

.pdf-page-count {
    font-size: 0.85em;
    opacity: 0.78;
}

.pdf-stale-badge {
    padding: 4px 12px;
    border-radius: 999px;
    background-color: alpha(@warning_color, 0.18);
    border: 1px solid alpha(@warning_color, 0.65);
    font-size: 0.82em;
    font-weight: 600;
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
    transition: background-color 160ms ease, color 160ms ease;
}

.file-tree-row:hover {
    background-color: alpha(@sidebar_fg_color, 0.07);
}

.outline-list {
    background-color: transparent;
}

.outline-list row {
    min-height: 34px;
    padding: 0;
    border-radius: 8px;
    background-color: transparent;
    transition: background-color 160ms ease, color 160ms ease;
}

.outline-list row:hover {
    background-color: alpha(@sidebar_fg_color, 0.07);
}

.outline-list row:selected {
    background-color: @accent_bg_color;
    color: @accent_fg_color;
}

.outline-row-content {
    padding: 4px 0;
}

.outline-section-label {
    font-size: 0.94em;
}

.outline-depth-0 {
    font-weight: 700;
}

.outline-depth-1 {
    font-weight: 600;
}

.outline-label-key {
    font-family: monospace;
    font-size: 0.86em;
    color: alpha(@sidebar_fg_color, 0.72);
}

.outline-label-icon {
    color: alpha(@sidebar_fg_color, 0.62);
}

.outline-list row:selected .outline-label-key {
    color: alpha(@accent_fg_color, 0.88);
}

.outline-list row:selected .outline-label-icon {
    color: @accent_fg_color;
}

.outline-group-start {
    border-top: 1px solid alpha(@borders, 0.55);
}

.file-tree-folder .file-tree-label {
    font-weight: 600;
}

.file-tree-label {
    font-size: 0.94em;
}

.file-tree-active {
    background-color: @accent_bg_color;
    color: @accent_fg_color;
    font-weight: 600;
}

.file-tree-active:hover {
    background-color: alpha(@accent_bg_color, 0.92);
}

.file-tree-active .file-tree-label,
.file-tree-active .file-tree-folder-icon,
.file-tree-active .file-tree-icon {
    color: @accent_fg_color;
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

.editor-split > separator {
    min-width: 12px;
    background-color: transparent;
    background-image: linear-gradient(
        to right,
        transparent,
        alpha(@borders, 0.85),
        transparent
    );
}

.editor-split > separator:hover {
    background-image: linear-gradient(
        to right,
        transparent,
        @accent_bg_color,
        transparent
    );
}

.rutex-pane {
    border: 1px solid alpha(@borders, 0.75);
    border-radius: 8px;
}

.rutex-pane.pane-active {
    border-color: alpha(@accent_bg_color, 0.55);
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
    background-color: @accent_bg_color;
    color: @accent_fg_color;
}

.rutex-editor textview.smooth-caret,
.rutex-editor-dark textview.smooth-caret {
    caret-color: transparent;
}

.selection-toolbar {
    color: @popover_fg_color;
}

.selection-toolbar-popover > contents {
    padding: 6px;
    border-radius: 12px;
}

.selection-toolbar button {
    min-width: 28px;
    min-height: 28px;
    padding: 3px;
    border-radius: 8px;
    color: @popover_fg_color;
    background-color: transparent;
    transition: background-color 160ms ease, color 160ms ease;
}

.selection-toolbar button:hover {
    background-color: alpha(@popover_fg_color, 0.08);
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
    border-radius: 12px;
}

.latex-completion-list {
    background-color: transparent;
}

.latex-completion-list row {
    min-height: 36px;
    margin: 0;
    padding: 0;
    border-radius: 8px;
    background-color: transparent;
    transition: background-color 160ms ease, color 160ms ease;
}

.latex-completion-list row:hover {
    background-color: alpha(@popover_fg_color, 0.08);
}

.latex-completion-list row:selected {
    background-color: @accent_bg_color;
    color: @accent_fg_color;
}

.latex-completion-row-content {
    padding: 6px 10px;
}

.latex-completion-list label {
    font-size: 0.96em;
}

.latex-completion-command {
    font-family: monospace;
    font-weight: 600;
}

.latex-completion-description {
    color: alpha(@popover_fg_color, 0.70);
    font-size: 0.86em;
}

.latex-completion-list row:selected .latex-completion-description {
    color: alpha(@accent_fg_color, 0.82);
}

.find-bar {
    padding: 6px;
    border-radius: 12px;
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    border: 1px solid alpha(@borders, 0.95);
}

.find-bar entry {
    min-height: 28px;
    border-radius: 8px;
    font-size: 0.94em;
}

.find-bar-button {
    min-width: 28px;
    min-height: 28px;
    padding: 3px;
    border-radius: 8px;
    color: alpha(@popover_fg_color, 0.82);
    background-color: transparent;
    transition: background-color 160ms ease, color 160ms ease;
}

.find-bar-button:hover {
    background-color: alpha(@popover_fg_color, 0.08);
}

.find-bar-button:disabled {
    opacity: 0.4;
}

.find-bar-toggle {
    min-width: 28px;
    min-height: 28px;
    padding: 1px 6px;
    border-radius: 8px;
    font-size: 0.80em;
    font-weight: 600;
    color: alpha(@popover_fg_color, 0.82);
    background-color: transparent;
}

.find-bar-toggle:hover {
    background-color: alpha(@popover_fg_color, 0.08);
}

.find-bar-toggle:checked {
    background-color: alpha(@accent_bg_color, 0.30);
    color: @popover_fg_color;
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
}

.git-remote-url {
    font-size: 0.88em;
}

.git-status-label {
    font-size: 0.90em;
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

.git-changes-list row {
    transition: background-color 160ms ease, color 160ms ease;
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
