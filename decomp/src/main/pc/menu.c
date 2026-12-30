/*
 * One Option panel for title, status and the Esc shortcut. Title and status
 * use the game's existing options task and overlay. Only the shortcut and
 * the telephone-style Save dialog need the separate held-frame task list.
 */
#ifdef PC_PORT

#include <psyq/sys/types.h>
#include <psyq/libgte.h>
#include <psyq/libgpu.h>

#include "common.h"
#include "main/display.h"
#include "main/display_types.h"
#include "main/fs.h"
#include "main/mc.h"
#include "main/mc_types.h"
#include "main/mem.h"
#include "main/pad.h"
#include "main/pad_types.h"
#include "main/sound.h"
#include "main/sound_ids.h"
#include "main/task.h"
#include "main/text.h"
#include "main/ui.h"
#include "main/ui_types.h"
#include "../display.h"
#include "../fs.h"
#include "../mc.h"
#include "../task.h"
#include "pc/ui_scene.h"

/* The host's side (pause_menu.rs). */
extern void pc_menu_available(s32 available);
extern s32 pc_menu_requested(void);
extern void pc_menu_taken(void);
extern s32 pc_save_anywhere_enabled(void);
extern void pc_options_reset(s32 category);
extern void pc_menu_quit(void);

/* The host's settings (settings.rs): categories, their rows, each row's
 * label and choices (NULL past the last; -1 the current one). */
extern s32       pc_options_categories(void);
extern const u8* pc_options_category(s32 category, s32 title);
extern s32       pc_options_count(s32 category);
extern const u8* pc_options_hint(s32 category, s32 row);
extern const u8* pc_options_label(s32 category, s32 row);
extern const u8* pc_options_choice(s32 category, s32 row, s32 choice);
extern s32       pc_options_needs_restart(s32 category, s32 row, s32 ever);
extern const u8* pc_options_restart_text(void);
extern void      pc_options_change(s32 category, s32 row, s32 delta);
extern void      pc_options_save(void);
extern const u8* pc_pad_text(s32 page, s32 row, s32 part);
extern void      pc_pad_change(s32 page, s32 row, s32 delta);
extern s32       pc_pad_can_switch(void);
extern s32       pc_pad_waiting(s32 cancel);
extern void      pc_pad_leave(s32 reset);

/* ui.c: the shared option-dialog state, kept across the menu. */
extern void pcUiSaveState(void);
extern void pcUiRestoreState(void);
enum { PC_MENU_CLOSED, PC_MENU_SETTINGS, PC_MENU_SAVE };
enum { OPTION_ROOT = -1, OPTION_VIDEO, OPTION_AUDIO, OPTION_CONTROLS, OPTION_GAMEPLAY, OPTION_CHEATS,
       OPTION_PAD, OPTION_FACE, OPTION_OTHER };
enum { PAD_TITLE, PAD_LABEL, PAD_VALUE, PAD_HINT };
enum { PAD_ROWS = 8, PAD_VIBRATION = 4, PAD_TEST = 5, PAD_FACE = 6, PAD_OTHER = 7 };
static s32 _gPcPadWaiting;
enum { ASK_NONE, ASK_DEFAULTS, ASK_TITLE, ASK_QUIT };

static const u8 _gPcMenuSaveText[] = "Save";
static const u8 _gPcMenuToTitleText[] = "Return to Title";
static const u8 _gPcMenuQuitGameText[] = "Quit Game";
static const u8 _gPcMenuDefaults[] = "Restore Defaults";
static const u8* const _gPcQuestions[] = { (const u8*)"Option", (const u8*)"Restore Defaults?",
    (const u8*)"Return to Title?", (const u8*)"Quit Game?" };
static const u8* const _gPcAnswers[] = { (const u8*)"No", (const u8*)"Yes" };

/* PE2PC's texts in the game's screens (item_menu.c, menu_prompt.c), listed
 * here with the menu's for translators. */
const u8 gPcTextMovedToBox[]  = "Moved to the item box.";
const u8 gPcTextQuantity[]    = "Quantity";
const u8 gPcTextSetNumber[]   = "Set the number with the directional\nbuttons. } button to confirm.";
const u8 gPcTextLevel[]       = "Lv.";
static TaskNode _gPcMenuTasks;
static s32 _gPcMenuState;
static s32 _gPcMenuCategory;
static s32 _gPcMenuAsk;
static s32 _gPcMenuQuestionRow;
static s32 _gPcMenuNative;
static s32 _gPcMenuPlaying;
static s32 _gPcMenuHostRows;
static s32 _gPcMenuActivated;
static s32 _gPcMenuCanSaveHere;
static s32 _gPcMenuSaveRequested;
static u32 _gPcMenuSaveWait;
static UiListRowCallback* _gPcMenuOriginalRows;
// The menus' font has no < or >: its guillemets point instead.
static u8        _gPcMenuCaretLeft[]  = "\xAB";
static u8        _gPcMenuCaretRight[] = "\xBB";
// A caret and the gap after it, in pixels; measured with the panel.
static s32       _gPcMenuCaretWidth;
enum { PC_MENU_CARET_GAP_PIXELS = 3 };
static UiObject* _gPcMenuPanel;
static void      _pcMenuDrawOptionRow(UiList* list, UiObject* object);
static UiListRowCallback _gPcMenuSettingRowCallbacks[] = { _pcMenuDrawOptionRow };
static UiList    _gPcMenuSettingList;
/* Where a row's choice is drawn, and each row's widest choice (content pixels). */
static s32 _gPcMenuChoiceX;
static s32 _gPcMenuRowChoiceWidth[16];
/* The game's last picture, shown dimmed behind the menu. */
static u16      _gPcMenuScreen[DISPLAY_SCREEN_WIDTH * DISPLAY_SCREEN_HEIGHT];
static TILE     _gPcMenuDimTile;
static DR_TPAGE _gPcMenuDimMode;
/* Quit to title asked, for gamemain.c's soft reset at the top of its loop. */
static s32 _gPcMenuTitleRequested;
/* Save anywhere ([gameplay] save_anywhere): the main-loop update gameplay
 * last found the player free to save in (pad_input.c), what it does before
 * and after a save, and the save dialog (main/mc.c's) while open. */
static u32       _gPcMenuSaveAllowedAt = (u32)-2;
static void      (*_gPcMenuSavePrepare)(void);
static void      (*_gPcMenuSaveDone)(void);
static UiObject* _gPcMenuSave;

/// Whether the game was free to save in the update before the menu opened.
static s32 _pcMenuCanSave(void)
{
    return _gPcMenuSavePrepare != NULL && gDisplayState.loopCount - _gPcMenuSaveAllowedAt <= 1;
}

/// Whether quitting to the title is possible: what the game's soft reset
/// needs (gamemain.c).
static s32 _pcMenuCanQuitToTitle(void)
{
    return gDisplayState.gameMode == DISPLAY_GAME_ACTIVE && gDisplayState.gameRunning != 0 && gDisplayState.demoScene == DISPLAY_DEMO_NONE;
}

/// Whether the game is in the field: playing, with no menu or dialog open
/// or pending. Going from room to room (stage.c's DISPLAY_MODE_DESCRIPTOR,
/// a few seconds each time, most of them with the game modal while the
/// room loads) is still the field, and so is the game's own menu over its
/// frozen frame (gPcGameMenuOpen), but not a new area's loading screen
/// (fs.c's gameFlowBeginLoadScreen until it ends). The host's 16:9 view
/// enlarges the scene only then.
int gPcGameMenuOpen;

/// pc_game_in_field when this menu opened: kept while it is up, the picture
/// behind it being the one the game showed.
static s32 _gPcMenuInField;
static s32 _gPcAreaLoaded;

/// A demo can restart from ITEM_MENU_ROOT_OPEN_PANEL without running the
/// menu close task. Its frozen frame and field state belong to the old session.
void pcResetFieldView(void)
{
    gPcGameMenuOpen = 0;
    _gPcMenuInField = 0;
    _gPcAreaLoaded  = 0;
    _gPcMenuNative = 0;
    _gPcMenuOriginalRows = NULL;
    _gPcMenuCanSaveHere = 0;
    _gPcMenuSaveRequested = 0;
    _gPcMenuSavePrepare = NULL;
    _gPcMenuTitleRequested = 0;
}

s32 pc_game_in_field(void)
{
    if (_gPcMenuState != PC_MENU_CLOSED) {
        return _gPcMenuInField;
    }
    if (gPcGameMenuOpen) {
        return 1;
    }
    // The field comes after an area's loading screen: until the first one
    // since the game started, what shows is the title's or the memory card's.
    // Attract replays load and draw real rooms with gameRunning cleared.
    // A return to the title resets both fields before the next session.
    if (gDisplayState.gameRunning == 0 && gDisplayState.demoScene == DISPLAY_DEMO_NONE) {
        _gPcAreaLoaded = 0;
        return 0;
    }
    if (gCdCmdQueue.bootLoadActive) {
        _gPcAreaLoaded = 1;
        return 0;
    }
    if (!_gPcAreaLoaded) {
        return 0;
    }
    if (gDisplayState.pendingMode == DISPLAY_MODE_DESCRIPTOR) {
        return 1;
    }
    // The map shortcut holds the live strips for one flip before fading
    // the captured room. Only DRAW_CLEAR (task only, no source) is the map.
    if (gDisplayState.pendingMode == DISPLAY_MODE_MAP) {
        return (gDisplayState.control.flags.flipMode & DISPLAY_FLIP_MODE_MASK) != DISPLAY_FLIP_TASK_ONLY ||
               gDisplayState.control.flags.imageSource != DISPLAY_IMAGE_NONE;
    }
    if ((gDisplayState.pendingMode & DISPLAY_MODE_MENU_GROUP_MASK) == DISPLAY_MODE_GAME_MENU_GROUP) {
        return 1;
    }
    return gDisplayState.gameMode == DISPLAY_GAME_ACTIVE && gDisplayState.pendingMode == DISPLAY_MODE_NONE;
}

/// Whether everything drawn now belongs to the interface: the game's menu
/// is up and the frame is held (no field drawn). The frozen scene is then
/// uploaded to the draw buffer, not drawn, and every packet (panels, the
/// portrait, the weapon icons) is the menu's.
s32 pc_game_all_ui(void)
{
    return gPcGameMenuOpen && (gDisplayState.control.flags.flipMode & 0xF) != DISPLAY_FLIP_FULL;
}

/// Widens `panel` (kept centred) to hold its title: the game's dialogs fit
/// their options only, its titles being short. The title is drawn in the
/// small face from three pixels in, on a tab a little wider.
static void _pcMenuFitTitle(UiPanel* panel, const u8* title)
{
    enum { PC_MENU_TITLE_MARGIN_PIXELS = 16 };
    TextDrawReq request;
    s32         wanted;

    request.glyphTable = TEXT_GLYPH_TABLE_SMALL;
    request.alignment  = TEXT_ALIGNMENT_RIGHT;
    request.x          = 0;
    request.y          = 0;
    textAlignLine(&request, title);
    wanted = -request.x + PC_MENU_TITLE_MARGIN_PIXELS;
    if ((s16)panel->bounds.unsignedRect.w < wanted) {
        panel->bounds.unsignedRect.w = wanted;
        panel->bounds.unsignedRect.x = -(wanted / 2);
    }
}

/// Draws a settings row: its label, then its choice between carets on the
/// selected row, "(restart)" beside a change that waits for one; Left and
/// Right change it. Laid out as the game's options rows are (options.c).
static void _pcMenuDrawSettingRow(UiList* list, UiObject* object)
{
    s32       row;
    s32       x;
    s32       y;
    u32       dim;
    const u8* choice;

    row = list->currentItemIndex;
    y   = list->rowTextY.signedValue;
    x   = object->panel.contentLeft.signedValue;
    dim = uiGetTextColor(object, USER_INTERFACE_TEXT_COLOR_DIMMED);
    textDrawUiLine(object, x + 6, y, pc_options_label(_gPcMenuCategory, row), list->colorRgb, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    x += _gPcMenuChoiceX;
    choice = pc_options_choice(_gPcMenuCategory, row, -1);
    if (list->selectedItemIndex == row) {
        textDrawUiLine(object, x, y, _gPcMenuCaretLeft, dim, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
        textDrawUiLine(object, x + _gPcMenuCaretWidth + textMeasureLineWidth(choice) + PC_MENU_CARET_GAP_PIXELS, y,
                       _gPcMenuCaretRight, dim, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    }
    textDrawUiLine(object, x + _gPcMenuCaretWidth, y, choice, uiGetTextColor(object, USER_INTERFACE_TEXT_COLOR_NORMAL),
                   TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    if (pc_options_needs_restart(_gPcMenuCategory, row, 0)) {
        textDrawUiLine(object, x + 2 * _gPcMenuCaretWidth + _gPcMenuRowChoiceWidth[row] + 4, y, pc_options_restart_text(),
                       dim, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    }
    if (list->rowInputEnabled == USER_INTERFACE_LIST_ROW_ACTIVE) {
        if (padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, PAD_BUTTON_RIGHT) != 0) {
            sndEvtRequestScriptStart(SOUND_MENU_CURSOR, 0, 0);
            pc_options_change(_gPcMenuCategory, row, 1);
        } else if (padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, PAD_BUTTON_LEFT) != 0) {
            sndEvtRequestScriptStart(SOUND_MENU_CURSOR, 0, 0);
            pc_options_change(_gPcMenuCategory, row, -1);
        }
    }
}

/// Entries in the original options overlay. Only borrow them while its
/// task is running. A direct Esc shortcut cannot assume the overlay is loaded.
enum { ORIGINAL_SOUND, ORIGINAL_MUSIC, ORIGINAL_CURSOR, ORIGINAL_VIBRATION, ORIGINAL_PACE, ORIGINAL_KEYS };

static s32 _pcMenuOriginalRow(s32 index)
{
    if (!_gPcMenuPlaying || !_gPcMenuNative || index < 0 || index > 1) {
        return -1;
    }
    switch (_gPcMenuCategory) {
        case OPTION_AUDIO:    return index == 0 ? ORIGINAL_SOUND : ORIGINAL_MUSIC;
        case OPTION_CONTROLS: return index == 0 ? ORIGINAL_PACE : ORIGINAL_KEYS;
        case OPTION_GAMEPLAY: return index == 0 ? ORIGINAL_CURSOR : -1;
        default:              return -1;
    }
}

static const u8* _pcMenuPageTitle(void)
{
    return _gPcMenuAsk || _gPcMenuCategory == OPTION_ROOT ? _gPcQuestions[_gPcMenuAsk] :
           _gPcMenuCategory >= OPTION_PAD ? pc_pad_text(_gPcMenuCategory - OPTION_PAD, 0, PAD_TITLE) :
           pc_options_category(_gPcMenuCategory, 0);
}

static void _pcMenuPage(UiObject* object, s32 category, s32 ask, s32 selected)
{
    UiList* list = &_gPcMenuSettingList;
    UiPanel* panel = &object->panel;
    s32 rows, width, row, choice, labelWidth, maxWidth;
    const u8* text;

    if (ask) {
        _gPcMenuQuestionRow = list->selectedItemIndex;
    }
    _gPcMenuAsk = ask;
    _gPcMenuCategory = category;
    memFillBytes(list, 0, sizeof(*list));
    if (ask) {
        rows = 2;
        selected = 0; // "No" even when the native cursor memory is on.
        width = 122;
    } else if (category == OPTION_ROOT) {
        rows = pc_options_categories() + 1 + _gPcMenuPlaying;
        width = 164;
    } else if (category >= OPTION_PAD) {
        width = 268;
        rows = PAD_ROWS + 1;
        _gPcMenuCaretWidth = textMeasureLineWidth(_gPcMenuCaretLeft) + PC_MENU_CARET_GAP_PIXELS;
    } else {
        _gPcMenuHostRows = pc_options_count(category);
        rows = _gPcMenuHostRows + 1; // Restore Defaults
        while (_pcMenuOriginalRow(rows - _gPcMenuHostRows - 1) >= 0) {
            rows++;
        }
        if (category == OPTION_CONTROLS) rows++;
        // Keep labels aligned, allowing space for translated choices and the
        // restart suffix. The native sound and pace rows start at x=120.
        _gPcMenuCaretWidth = textMeasureLineWidth(_gPcMenuCaretLeft) + PC_MENU_CARET_GAP_PIXELS;
        labelWidth = 0;
        maxWidth = 0;
        for (row = 0; row < _gPcMenuHostRows && row < ARRAY_SIZE(_gPcMenuRowChoiceWidth); row++) {
            width = textMeasureLineWidth(pc_options_label(category, row));
            if (width > labelWidth) {
                labelWidth = width;
            }
            _gPcMenuRowChoiceWidth[row] = 0;
            for (choice = 0; (text = pc_options_choice(category, row, choice)) != NULL; choice++) {
                width = textMeasureLineWidth(text);
                if (width > _gPcMenuRowChoiceWidth[row]) {
                    _gPcMenuRowChoiceWidth[row] = width;
                }
            }
            width = 2 * _gPcMenuCaretWidth + _gPcMenuRowChoiceWidth[row];
            if (pc_options_needs_restart(category, row, 1)) {
                width += 4 + textMeasureLineWidth(pc_options_restart_text());
            }
            if (width > maxWidth) {
                maxWidth = width;
            }
        }
        width = 268;
        _gPcMenuChoiceX = labelWidth + 18;
        if (_gPcMenuChoiceX < 138) {
            _gPcMenuChoiceX = 138;
        }
        if (_gPcMenuChoiceX + maxWidth + 6 > width) {
            _gPcMenuChoiceX = width - maxWidth - 6;
        }
    }
    list->rowCallbacks = _gPcMenuSettingRowCallbacks;
    list->itemCount = rows;
    list->visibleRowCount.unsignedValue = rows;
    // Keep the 13-row Cheats page inside the same footprint as 12 rows.
    list->rowHeight = rows > 12 ? 13 : (rows > 10 ? 14 : (rows > 8 ? 15 : 17));
    list->wrapNavigation = !ask;
    uiFitPanelToList(list, panel);
    list->flags = USER_INTERFACE_LIST_SHARED_ROW_CALLBACK;
    list->selectedItemIndex = selected;
    uiSetPanelContentSize(panel, width, 0);
    panel->bounds.rect.x = -(panel->bounds.rect.w / 2);
    panel->bounds.rect.y = -(panel->bounds.rect.h / 2) - (_gPcMenuNative && _gPcMenuPlaying ? (rows >= 12 ? 25 : 17) : 0);
    _pcMenuFitTitle(panel, _pcMenuPageTitle());
}

// Device names, bindings and the motor test can change on the input
// thread. Measure their current value instead of caching a fixed choice list.
static void _pcMenuDrawPadRow(UiList* list, UiObject* object)
{
    s32 page = _gPcMenuCategory - OPTION_PAD;
    s32 row = list->currentItemIndex;
    s32 x = object->panel.contentLeft.signedValue;
    s32 y = list->rowTextY.signedValue;
    s32 selected = list->selectedItemIndex == row;
    s32 adjustable = page != 0 || (row < PAD_TEST && (row != 0 || pc_pad_can_switch()));
    const u8* value = pc_pad_text(page, row, PAD_VALUE);
    s32 width = textMeasureLineWidth(value);
    u32 dim = uiGetTextColor(object, USER_INTERFACE_TEXT_COLOR_DIMMED);
    s32 delta;

    textDrawUiLine(object, x + 6, y, pc_pad_text(page, row, PAD_LABEL), list->colorRgb, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    x += 138;
    if (width + 2 * _gPcMenuCaretWidth > 124) x -= width + 2 * _gPcMenuCaretWidth - 124;
    if (selected && adjustable && !_gPcPadWaiting) {
        textDrawUiLine(object, x, y, _gPcMenuCaretLeft, dim, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
        textDrawUiLine(object, x + _gPcMenuCaretWidth + width + PC_MENU_CARET_GAP_PIXELS, y,
                       _gPcMenuCaretRight, dim, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    }
    textDrawUiLine(object, x + _gPcMenuCaretWidth, y, value, uiGetTextColor(object, USER_INTERFACE_TEXT_COLOR_NORMAL),
                   TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    if (selected && _gPcMenuNative) uiSetPromptText(pc_pad_text(page, row, PAD_HINT), 0, 0);
    if (_gPcPadWaiting || list->rowInputEnabled != USER_INTERFACE_LIST_ROW_ACTIVE) return;
    delta = padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, PAD_BUTTON_RIGHT) ? 1 :
            padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, PAD_BUTTON_LEFT) ? -1 : 0;
    if (adjustable && delta) {
        pc_pad_change(page, row, delta);
        sndEvtRequestScriptStart(SOUND_MENU_CURSOR, 0, 0);
    } else if ((page != 0 || row >= PAD_VIBRATION) && padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, gPadConfirmButtonMask)) {
        _gPcMenuActivated = row;
    }
}

static void _pcMenuDrawOptionRow(UiList* list, UiObject* object)
{
    static const u8* const help[] = {
        (const u8*)"Adjust picture quality.",
        (const u8*)"Adjust sound and volume.",
        (const u8*)"Adjust the controls.",
        (const u8*)"Change gameplay settings.",
        (const u8*)"Choose which cheats to use."
    };
    s32 row = list->currentItemIndex;
    s32 current = row == list->selectedItemIndex;
    s32 original;
    const u8* label;
    const u8* hint;

    if (_gPcMenuAsk) {
        label = _gPcAnswers[row];
        hint = _gPcMenuAsk == ASK_DEFAULTS ? (const u8*)"Reset only this category?" : (const u8*)"Unsaved progress will be lost.";
    } else if (_gPcMenuCategory == OPTION_ROOT) {
        if (row < pc_options_categories()) {
            label = pc_options_category(row, 0);
            hint = row < ARRAY_SIZE(help) ? help[row] : label;
        } else if (row == pc_options_categories() && _gPcMenuPlaying) {
            label = _gPcMenuToTitleText;
            hint = (const u8*)"Return to the title screen.";
        } else {
            label = _gPcMenuQuitGameText;
            hint = (const u8*)"Close the game.";
        }
    } else if (_gPcMenuCategory >= OPTION_PAD && row < PAD_ROWS) {
        _pcMenuDrawPadRow(list, object);
        return;
    } else if (_gPcMenuCategory > OPTION_PAD) {
        label = (const u8*)"Back";
        hint = (const u8*)"Return to controller settings.";
    } else if (_gPcMenuCategory == OPTION_PAD) {
        label = _gPcMenuDefaults;
        hint = (const u8*)"Reset controller and all bindings.";
    } else if (_gPcMenuCategory == OPTION_CONTROLS && row == _gPcMenuHostRows) {
        label = pc_pad_text(0, 0, PAD_TITLE);
        hint = (const u8*)"Select, adjust or remap a pad.";
    } else if (row < _gPcMenuHostRows) {
        _pcMenuDrawSettingRow(list, object);
        if (current && _gPcMenuNative) {
            uiSetPromptText(pc_options_hint(_gPcMenuCategory, row), 0, 0);
        }
        return;
    } else {
        original = _pcMenuOriginalRow(row - _gPcMenuHostRows - (_gPcMenuCategory == OPTION_CONTROLS));
        if (original >= 0) {
            _gPcMenuOriginalRows[original](list, object);
            return;
        }
        label = _gPcMenuDefaults;
        hint = (const u8*)"Reset this category.";
    }
    textDrawUiLine(object, object->panel.contentLeft.signedValue + 6, list->rowTextY.signedValue,
                   label, list->colorRgb, TEXT_DRAW_OUTLINED, TEXT_ALIGNMENT_LEFT);
    if (current && _gPcMenuNative) {
        uiSetPromptText(hint, 0, 0);
    }
    if (list->rowInputEnabled == USER_INTERFACE_LIST_ROW_ACTIVE &&
        padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, gPadConfirmButtonMask)) {
        _gPcMenuActivated = row;
    }
}

static void _pcMenuResetCategory(void)
{
    McSaveData* save = &gMcSaveData[MEMORY_CARD_SAVE_LIVE];
    if (_gPcMenuCategory == OPTION_PAD) {
        pc_pad_leave(1);
        return;
    }
    pc_options_reset(_gPcMenuCategory);
    if (!_gPcMenuNative || !_gPcMenuPlaying) {
        return;
    }
    switch (_gPcMenuCategory) {
        case OPTION_AUDIO:
            save->state.soundMode = MEMORY_CARD_OPTION_SOUND_STEREO;
            save->state.musicVolume = MEMORY_CARD_OPTION_MUSIC_FULL_VOLUME;
            sndOutputSetStereo(SOUND_OUTPUT_STEREO);
            midiApplyMusicVolume(MIDI_MUSIC_VOLUME_SAVED);
            break;
        case OPTION_CONTROLS:
            save->state.buttonLayout = MEMORY_CARD_OPTION_BUTTON_LAYOUT_A;
            save->state.moveMode = MEMORY_CARD_OPTION_MOVEMENT_WALK;
            break;
        case OPTION_GAMEPLAY:
            save->state.cursorMode = MEMORY_CARD_OPTION_CURSOR_MEMORY;
            break;
    }
}

void pcOptionsUpdate(Task* task, UiListRowCallback* nativeRows)
{
    UiObject* object = task->spawnArg2.pointer;
    UiObject* child;
    s32 row, back, menu;

    if (task->state == 0) {
        _gPcMenuNative = nativeRows != NULL;
        _gPcMenuOriginalRows = nativeRows;
        _gPcMenuPlaying = _pcMenuCanQuitToTitle();
        _pcMenuPage(object, OPTION_ROOT, ASK_NONE, 0);
        task->state = 1;
    }
    object->result = USER_INTERFACE_RESULT_NONE;
    _gPcMenuActivated = -1;
    uiDrawPanelLabel(&object->panel, (const char*)_pcMenuPageTitle());
    _gPcPadWaiting = _gPcMenuCategory > OPTION_PAD && pc_pad_waiting(0);
    uiUpdateList(&_gPcMenuSettingList, &object->panel);

    back = pc_menu_requested();
    if (back) {
        pc_menu_taken();
    }
    if (_gPcPadWaiting) {
        if (back) pc_pad_waiting(1);
        return;
    }
    if (task->firstChild != NULL) {
        child = task->firstChild->spawnArg2.pointer;
        if (child->result == USER_INTERFACE_RESULT_CONFIRM || back) {
            uiStartTreeClosing(child, child->owner);
            object->panel.control.word = USER_INTERFACE_PANEL_ACTIVE;
        } else if (child->result == USER_INTERFACE_RESULT_CANCEL) {
            pc_options_save();
            object->result = child->result;
            _gPcMenuNative = 0;
        }
        return;
    }
    if (object->panel.control.word != USER_INTERFACE_PANEL_ACTIVE) {
        return;
    }
    back = back || padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, gPadCancelButtonMask);
    menu = padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, gPadMenuButtonMask);
    row = _gPcMenuActivated;
    // Change pages only after uiUpdateList has finished walking its rows.
    if (!menu && !back && row < 0) {
        return;
    }
    sndEvtRequestScriptStart(back || menu ? SOUND_MENU_CANCEL : SOUND_MENU_CONFIRM, 0, 0);
    if (_gPcMenuAsk) {
        if (!back && !menu && row == 1) {
            if (_gPcMenuAsk == ASK_QUIT) {
                pc_menu_quit();
                return;
            }
            if (_gPcMenuAsk == ASK_TITLE) {
                _gPcMenuNative = 0;
                if (nativeRows) {
                    gDisplayState.gameMode = DISPLAY_GAME_RESTART;
                } else {
                    _gPcMenuTitleRequested = 1;
                    object->result = USER_INTERFACE_RESULT_CONFIRM;
                }
                return;
            }
            _pcMenuResetCategory();
        }
        _pcMenuPage(object, _gPcMenuCategory, ASK_NONE, _gPcMenuQuestionRow);
    } else if (menu || back) {
        if (_gPcMenuCategory != OPTION_ROOT) {
            if (_gPcMenuCategory >= OPTION_PAD) pc_pad_leave(0);
            pc_options_save();
            if (!menu && _gPcMenuCategory > OPTION_PAD) {
                _pcMenuPage(object, OPTION_PAD, ASK_NONE, _gPcMenuCategory == OPTION_FACE ? PAD_FACE : PAD_OTHER);
                return;
            }
            if (!menu && _gPcMenuCategory == OPTION_PAD) {
                _pcMenuPage(object, OPTION_CONTROLS, ASK_NONE, pc_options_count(OPTION_CONTROLS));
                return;
            }
            if (!menu) {
                _pcMenuPage(object, OPTION_ROOT, ASK_NONE, _gPcMenuCategory);
                return;
            }
        }
        _gPcMenuNative = 0;
        _gPcMenuOriginalRows = NULL;
        object->resultValue = USER_INTERFACE_PANEL_ACTIVE;
        object->result = menu ? USER_INTERFACE_RESULT_CANCEL : USER_INTERFACE_RESULT_CONFIRM;
    } else if (_gPcMenuCategory == OPTION_CONTROLS && row == _gPcMenuHostRows) {
        _pcMenuPage(object, OPTION_PAD, ASK_NONE, 0);
    } else if (_gPcMenuCategory == OPTION_PAD && (row == PAD_FACE || row == PAD_OTHER)) {
        pc_pad_leave(0);
        _pcMenuPage(object, row == PAD_FACE ? OPTION_FACE : OPTION_OTHER, ASK_NONE, 0);
    } else if (_gPcMenuCategory > OPTION_PAD && row == PAD_ROWS) {
        pc_options_save();
        _pcMenuPage(object, OPTION_PAD, ASK_NONE, _gPcMenuCategory == OPTION_FACE ? PAD_FACE : PAD_OTHER);
    } else if (_gPcMenuCategory >= OPTION_PAD && row < PAD_ROWS) {
        pc_pad_change(_gPcMenuCategory - OPTION_PAD, row, 0);
    } else if (_gPcMenuCategory != OPTION_ROOT) {
        _pcMenuPage(object, _gPcMenuCategory, ASK_DEFAULTS, 0);
    } else if (row < pc_options_categories()) {
        _pcMenuPage(object, row, ASK_NONE, 0);
    } else {
        _pcMenuPage(object, OPTION_ROOT, row == pc_options_categories() && _gPcMenuPlaying ? ASK_TITLE : ASK_QUIT, 0);
    }
}

static void _pcMenuUpdateSettingsTask(Task* task)
{
    pcOptionsUpdate(task, NULL);
}

/// The settings panel's recipe: a titled panel, sized on its first update.
static UiObjectDesc _gPcMenuSettingsDesc = {
    USER_INTERFACE_PANEL_TITLE_STYLE, { -100, -60, 200, 120 }, 32, 0, TASK_BODY_NONE, TASK_PRIORITY_CONTROL, _pcMenuUpdateSettingsTask, 0
};

static void _pcMenuOpenSettings(void)
{
    TaskNode*    previous;
    TaskSpawnArg none;

    none.value = 0;
    previous   = taskGetActiveList();
    taskSetActiveList(&_gPcMenuTasks);
    _gPcMenuPanel = uiSpawnObject(&_gPcMenuSettingsDesc, none, USER_INTERFACE_PANEL_ACTIVE, 1, NULL);
    taskSetActiveList(previous);
    _gPcMenuState = PC_MENU_SETTINGS;
}

/// Opens the game's save (as a telephone's) over the held game.
static void _pcMenuOpenSave(void)
{
    TaskNode*    previous;
    TaskSpawnArg none;

    _gPcMenuSavePrepare();
    none.value = 0;
    previous   = taskGetActiveList();
    taskSetActiveList(&_gPcMenuTasks);
    _gPcMenuSave = uiSpawnObject(&gMcDialogDescriptors[MEMORY_CARD_DIALOG_SAVE], none, USER_INTERFACE_PANEL_ACTIVE, 1, NULL);
    taskSetActiveList(previous);
    if (_gPcMenuSave == NULL) {
        _gPcMenuSaveDone();
    }
    _gPcMenuState = PC_MENU_SAVE;
}

static s32 _pcMenuAvailable(void)
{
    return gDisplayState.displayOwner == DISPLAY_OWNER_GAME_LOOP && gDisplayState.height == DISPLAY_SCREEN_HEIGHT;
}

/// Whether the menu may open now: available, with nothing holding the
/// screen or streaming a scene.
static s32 _pcMenuCanOpen(s32 blocked)
{
    return !blocked && _pcMenuAvailable() && gCdCmdQueue.paceToSceneTiming == 0;
}

static void _pcMenuOpen(s32 save)
{
    RECT area;

    _gPcMenuInField = pc_game_in_field();
    // The last picture drawn, kept to be drawn again behind the menu.
    DrawSync(0);
    area   = gDisplayState.drawEnv[gDisplayState.otBuffer].clip;
    area.w = DISPLAY_SCREEN_WIDTH;
    area.h = DISPLAY_SCREEN_HEIGHT;
    StoreImage(&area, (u_long*)_gPcMenuScreen);
    DrawSync(0);

    _gPcMenuTasks.next = NULL;
    _gPcMenuTasks.prev = &_gPcMenuTasks;
    pcUiSaveState();
    sndEvtRequestScriptDuckAcquire();
    if (save) {
        _pcMenuOpenSave();
    } else {
        _pcMenuOpenSettings();
    }
}

static void _pcMenuAfterClosing(void)
{
    // Back to the game: its dialogs as they were, its sound, and no button
    // the menu took reaching it.
    pcUiRestoreState();
    sndEvtRequestScriptDuckRelease();
    padStartInputBlock(0);
    _gPcMenuState = PC_MENU_CLOSED;
}

/// Draws the menu's frame: the saved picture, dimmed, under its ordering
/// table, into buffer `bufferIndex`, then shows it.
static void _pcMenuPresent(s32 bufferIndex)
{
    RECT area;
    s32  i;

    area   = gDisplayState.drawEnv[bufferIndex].clip;
    area.w = DISPLAY_SCREEN_WIDTH;
    area.h = DISPLAY_SCREEN_HEIGHT;
    PutDrawEnv(&gDisplayState.drawEnv[bufferIndex]);
    LoadImage(&area, (u_long*)_gPcMenuScreen);
    DrawSync(0);

    // Halved, as the game's own pause screen dims (gamemain.c).
    setDrawTPage(&_gPcMenuDimMode, true, true, getTPage(0, GPU_BLEND_AVERAGE, 0, 0));
    DrawPrim(&_gPcMenuDimMode);
    setTile(&_gPcMenuDimTile);
    setRGB0(&_gPcMenuDimTile, 0, 0, 0);
    setSemiTrans(&_gPcMenuDimTile, true);
    _gPcMenuDimTile.x0 = -DISPLAY_SCREEN_WIDTH / 2;
    _gPcMenuDimTile.y0 = -DISPLAY_SCREEN_HEIGHT / 2 - gDisplayState.vramYOffset;
    _gPcMenuDimTile.w  = DISPLAY_SCREEN_WIDTH;
    _gPcMenuDimTile.h  = DISPLAY_SCREEN_HEIGHT;
    DrawPrim(&_gPcMenuDimTile);

    DrawOTag((u_long*)gGpuFrameOrderingTables[bufferIndex].tag);
    DrawSync(0);
    VSync(0);
    // The display area showing what was just drawn.
    for (i = 0; i < 2; i++) {
        if (gDisplayState.dispEnv[i].disp.y == area.y && gDisplayState.dispEnv[i].disp.x == area.x) {
            PutDispEnv(&gDisplayState.dispEnv[i]);
        }
    }
}

s32 pcMenuFrame(s32 blocked)
{
    TaskNode* previous;
    s32       bufferIndex;

    // Whether the game draws its own frames, where the menu can open (a
    // moment's block aside): elsewhere the host asks to quit at once.
    pc_menu_available(_pcMenuAvailable());
    if (_gPcMenuState == PC_MENU_CLOSED) {
        // Esc is Back in a native Option task. Never stack two Option panels.
        if (_gPcMenuNative) {
            return 0;
        }
        if (gPcGameMenuOpen && pc_menu_requested()) {
            pc_menu_taken();
            gPadStates[0].pressedButtons |= gPadCancelButtonMask;
            return 0;
        }
        if (_gPcMenuSaveRequested && !gPcGameMenuOpen) {
            // After Exit the field may need several frames to restore its
            // resources. Only accept a fresh check from the restored player.
            if (!pc_save_anywhere_enabled() || ++_gPcMenuSaveWait > 60 || !_pcMenuCanQuitToTitle()) {
                _gPcMenuSaveRequested = 0;
            } else if (_pcMenuCanSave() && _pcMenuCanOpen(blocked) && gDisplayState.pendingMode == DISPLAY_MODE_NONE) {
                _gPcMenuSaveRequested = 0;
                pc_menu_taken();
                _pcMenuOpen(1);
            }
            if (_gPcMenuState == PC_MENU_CLOSED) {
                return 0;
            }
        } else {
            if (!pc_menu_requested() || !_pcMenuCanOpen(blocked)) {
                return 0;
            }
            pc_menu_taken();
            _pcMenuOpen(0);
        }
    } else if (_gPcMenuSave != NULL && pc_menu_requested()) {
        pc_menu_taken(); // The card dialog handles its own cancellation.
    }

    // A frame of the menu's own: the buffers' other half, as the game's
    // frames alternate, and none of the game's clocks.
    bufferIndex              = gDisplayState.otBuffer ^ 1;
    gDisplayState.otBuffer   = bufferIndex;
    gDisplayState.drawBuffer = bufferIndex;
    gDisplayState.animFrame++;
    _gpuBeginOt(bufferIndex);
    gGpuSystemPrimCursor = gDisplayStaticPrimitiveArena + bufferIndex * (s32)(sizeof(gDisplayStaticPrimitiveArena) / 2);
    gGpuPrimCursor       = gGpuPrimitiveBufferBase + bufferIndex * (gGpuPrimitiveBufferBytes >> 1);

    previous = taskGetActiveList();
    taskExecList(&_gPcMenuTasks);
    taskSetActiveList(previous);

    if (_gPcMenuPanel != NULL && _gPcMenuPanel->result != USER_INTERFACE_RESULT_NONE) {
        uiStartTreeClosing(_gPcMenuPanel, NULL);
        _gPcMenuPanel = NULL;
    }
    // The save answered (saved or not): back to the game.
    if (_gPcMenuSave != NULL && (_gPcMenuSave->result == USER_INTERFACE_RESULT_CONFIRM || _gPcMenuSave->result == USER_INTERFACE_RESULT_CANCEL)) {
        uiStartTreeClosing(_gPcMenuSave, NULL);
        _gPcMenuSave = NULL;
        _gPcMenuSaveDone();
    }
    if (_gPcMenuPanel == NULL && _gPcMenuSave == NULL && _gPcMenuTasks.next == NULL) {
        _pcMenuAfterClosing();
    }

    cdCmdService();
    _pcMenuPresent(bufferIndex);
    return 1;
}

/// The menu's own texts (not the game's, so not on the disc), for the host's
/// extract to list for translators (mods' strings/ translate them as the
/// game's); `count` gets how many.
const u8* const* pcMenuTexts(s32* count)
{
    static const u8* const texts[] = {
        (const u8*)"Adjust picture quality.",
        (const u8*)"Adjust sound and volume.",
        (const u8*)"Adjust the controls.",
        (const u8*)"Change gameplay settings.",
        (const u8*)"Choose which cheats to use.",
        (const u8*)"Reset only this category?",
        (const u8*)"Unsaved progress will be lost.",
        (const u8*)"Return to the title screen.",
        (const u8*)"Close the game.",
        (const u8*)"Reset this category.",
        (const u8*)"Save your progress.",
        (const u8*)"Default pace",
        (const u8*)"Option",
        _gPcMenuSaveText, gPcTextMovedToBox, gPcTextQuantity, gPcTextSetNumber, gPcTextLevel,
        _gPcMenuToTitleText, _gPcMenuQuitGameText, _gPcMenuDefaults,
        (const u8*)"No", (const u8*)"Yes", (const u8*)"Return to Title?", (const u8*)"Quit Game?", (const u8*)"Restore Defaults?",
    };

    *count = ARRAY_SIZE(texts);
    return texts;
}

s32 pcMenuTakeTitleRequest(void)
{
    s32 requested;

    // The held-frame task must finish restoring its state before soft reset.
    if (_gPcMenuState != PC_MENU_CLOSED) {
        return 0;
    }
    requested              = _gPcMenuTitleRequested;
    _gPcMenuTitleRequested = 0;
    return requested;
}

// Capture field eligibility separately from the opt-in. Cheats can change
// while the player is inside this same inventory.
void pcMenuEnterInventory(void)
{
    _gPcMenuCanSaveHere = _pcMenuCanSave();
    _gPcMenuSaveRequested = 0;
}

static void _pcDrawSave(UiList* list, UiObject* object)
{
    TextDrawReq request;
    request.x = object->panel.contentOriginX.unsignedValue + list->rowTextX.unsignedValue;
    request.y = object->panel.contentOriginY.unsignedValue + list->rowTextY.unsignedValue;
    request.otIndex = object->panel.otIndex.signedValue + 1;
    request.colorRgb = list->colorRgb;
    request.glyphTable = TEXT_GLYPH_TABLE_SMALL;
    request.alignment = TEXT_ALIGNMENT_LEFT;
    request.drawMode = TEXT_DRAW_FILL_ONLY;
    textDrawString(&request, _gPcMenuSaveText);
    if (list->rowInputEnabled == USER_INTERFACE_LIST_ROW_ACTIVE) {
        uiSetPromptText((const u8*)"Save your progress.", 0, 0);
        if (padCheckButtons(0, PAD_BUTTON_QUERY_PRESSED, gPadConfirmButtonMask) &&
            _gPcMenuCanSaveHere && pc_save_anywhere_enabled()) {
            _gPcMenuSaveRequested = 1;
            _gPcMenuSaveWait = 0;
            _gPcMenuSavePrepare = NULL;
            object->result = USER_INTERFACE_RESULT_CANCEL;
        }
    }
}

// The original six callbacks live in the gameplay overlay. Keep its table
// intact and borrow a seven-row copy only while Save is visible.
void pcMenuConfigureInventory(UiList* list, UiPanel* panel, s32 initial)
{
    static UiListRowCallback expanded[7];
    static UiListRowCallback* original;
    s32 i;
    s32 selected;
    s32 count = _gPcMenuCanSaveHere && pc_save_anywhere_enabled() ? 7 : 6;
    if (!initial && list->itemCount == count) {
        return;
    }
    if (list->rowCallbacks != expanded) {
        original = list->rowCallbacks;
    }
    selected = list->selectedItemIndex;
    if (selected == list->itemCount - 1 || selected >= count) {
        selected = count - 1;
    }
    if (count == 7) {
        for (i = 0; i < 5; ++i) {
            expanded[i] = original[i];
        }
        expanded[5] = _pcDrawSave;
        expanded[6] = original[5];
        list->rowCallbacks = expanded;
    } else {
        list->rowCallbacks = original;
    }
    list->itemCount = count;
    list->visibleRowCount.unsignedValue = count;
    uiFitPanelToList(list, panel);
    if (!initial || gMcSaveData[MEMORY_CARD_SAVE_LIVE].state.cursorMode == MEMORY_CARD_OPTION_CURSOR_MEMORY) {
        list->selectedItemIndex = selected;
    }
}

void pcMenuAllowSave(void (*prepare)(void), void (*done)(void))
{
    _gPcMenuSaveAllowedAt = gDisplayState.loopCount;
    _gPcMenuSavePrepare   = prepare;
    _gPcMenuSaveDone      = done;
}

#endif
