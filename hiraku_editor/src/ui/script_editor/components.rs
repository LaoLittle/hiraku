use crate::ui::widgets::{
    BoundaryPolicy, DialogHost, DialogShell, ScrollAxis, ScrollContainer, ScrollExtent,
};
use bevy::prelude::Component;
use hiraku_lsp::NavigationLocation;

fn script_side_scroll() -> ScrollContainer {
    ScrollContainer {
        axis: ScrollAxis::Vertical,
        boundary: BoundaryPolicy::Contain,
        extent: ScrollExtent::Computed,
    }
}

fn references_dialog_shell() -> DialogShell {
    DialogShell {
        host: DialogHost::InWindow,
        open: false,
        close_on_backdrop: true,
        close_on_escape: true,
    }
}

// ---------------------------------------------------------------------------
// Marker components
// ---------------------------------------------------------------------------

#[derive(Component, Default, Clone, Copy)]
pub struct ScriptWorkspaceRoot;

/// Marker on the focusable center code editor surface; checked by global shortcut guards
/// alongside `EditableText` so typing in the code editor never triggers workbench hotkeys.
#[derive(Component, Default, Clone, Copy)]
pub struct CodeEditorSurface;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileExplorerPane;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileExplorerSplitter;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileExplorerSearchInput;

#[derive(Component, Default, Clone, Copy)]
#[require(ScrollContainer = script_side_scroll())]
pub(super) struct FileExplorerScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileExplorerTreeList;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileExplorerNewFileBtn;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileExplorerNewFolderBtn;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileExplorerRefreshBtn;

#[derive(Component, Clone, Default)]
pub(super) struct FileTreeFolderRow {
    pub(super) folder_path: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct FileTreeFolderNewFileBtn {
    pub(super) folder_path: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct FileTreeFileRow {
    pub(super) file_path: String,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorTabsRow;

#[derive(Component, Clone, Default)]
pub(super) struct CodeEditorTabBtn {
    pub(super) file_path: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct CodeEditorTabCloseBtn {
    pub(super) file_path: String,
}

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorGutterLayer;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorTextViewport;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorContentLayer;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorActiveLineBar;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorOverlayLayer;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorCaretNode;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorScrollbarTrack;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorScrollbarThumb;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorHScrollbarTrack;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorHScrollbarThumb;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorRightRail;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorMinimapSurface;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorMinimapCanvas;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorMinimapViewportFrame;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorMetricProbe;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorWideMetricProbe;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorLineText;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorStatusLeft;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorStatusHintsToggle;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorStatusHintsText;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorStatusRight;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorCompletionPopup;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorHoverPopup;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReadOnlyBanner;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReadOnlyBannerIcon;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReadOnlyBannerText;

#[derive(Component, Default, Clone, Copy)]
#[require(DialogShell = references_dialog_shell())]
pub(super) struct CodeEditorReferencesBackdrop;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReferencesPopup;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReferencesHeader;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReferencesTitle;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReferencesCloseBtn;

#[derive(Component, Default, Clone, Copy)]
#[require(ScrollContainer = script_side_scroll())]
pub(super) struct CodeEditorReferencesScrollArea;

#[derive(Component, Default, Clone, Copy)]
pub(super) struct CodeEditorReferencesList;

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CodeEditorReferenceRow(pub(super) usize);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct CodeEditorCompletionRow(pub(super) usize);

/// In-panel anchor that resolves the hosting OS window / camera for the shared context menu overlay.
#[derive(Component, Default, Clone, Copy)]
pub(super) struct FileContextMenuPopup;

/// Live root of the shared `ui::widgets::context_menu` overlay for the Script Editor.
#[derive(Component, Clone)]
pub(super) struct FileContextMenuRoot {
    pub(super) revision: u64,
    pub(super) actions: Vec<FileContextAction>,
}

#[derive(Component, Clone)]
pub(super) enum FileContextAction {
    OpenFile(String),
    OpenInStory(String),
    RenameFile(String),
    DeleteFile(String),
    NewFileInFolder(String),
    NewFolderInFolder(String),
    RenameFolder(String),
    DeleteFolder(String),
    JumpToLocation(NavigationLocation),
    OpenReferencesPopup {
        symbol_name: String,
        references: Vec<NavigationLocation>,
    },
    CopySelection,
    CutSelection,
    PasteClipboard,
    SelectAll,
    FormatActiveDocument,
}
