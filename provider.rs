#![allow(non_snake_case, non_upper_case_globals)]
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
    Mutex,
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        System::{Com::SAFEARRAY, Ole::*, Threading::GetCurrentThreadId, Variant::*},
        UI::Accessibility::*,
    },
};

const HOST: usize = 0;
const DOC: usize = 1;
const HEADING: usize = 2;
const PARAGRAPH: usize = 3;
const LINK: usize = 4;
const FIELD: usize = 5;
const NAMES: [&str; 6] = ["PageHost", "Page", "Garden", "Read seeds before planting.", "seeds", "Notes"];
const TYPES: [UIA_CONTROLTYPE_ID; 6] = [
    UIA_PaneControlTypeId,
    UIA_DocumentControlTypeId,
    UIA_TextControlTypeId,
    UIA_GroupControlTypeId,
    UIA_HyperlinkControlTypeId,
    UIA_EditControlTypeId,
];
const CHILDREN: [&[usize]; 6] = [&[DOC], &[HEADING, PARAGRAPH, FIELD], &[], &[LINK], &[], &[]];
const PARENT: [usize; 6] = [HOST, HOST, DOC, DOC, PARAGRAPH, DOC];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Snapshot {
    hwnd: usize,
    rect: [RECT; 6],
    focus: i32,
    visible: i32,
}
#[derive(Clone)]
struct Page {
    state: Snapshot,
    value: String,
}

static PAGES: Mutex<[Option<Page>; 2]> = Mutex::new([None, None]);
static UI: AtomicU32 = AtomicU32::new(0);
static AGILE: AtomicBool = AtomicBool::new(false);
static RAISING: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
struct Id {
    tab: usize,
    node: usize,
}

impl Id {
    fn at(self, node: usize) -> Self {
        Self { node, ..self }
    }

    fn read(self, method: &str) -> Result<Page> {
        let page = PAGES.lock().unwrap()[self.tab].clone();
        eprintln!(
            "call {} {} {} {} {} raising={} live={}",
            unsafe { GetCurrentThreadId() },
            UI.load(SeqCst),
            self.tab,
            self.node,
            method,
            RAISING.load(SeqCst),
            page.is_some()
        );
        page.ok_or_else(|| Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32)))
    }

    fn element(self) -> IRawElementProviderSimple {
        if AGILE.load(SeqCst) {
            agile::element(self)
        } else {
            apartment::element(self)
        }
    }

    fn action(self, op: i32, text: &str) {
        unsafe { queue_action(self.tab as i32, self.node as i32, op, text.as_ptr(), text.len()) }
    }
}

extern "C" {
    fn queue_action(tab: i32, node: i32, op: i32, bytes: *const u8, len: usize);
}

#[no_mangle]
pub extern "C" fn start_provider(agile: i32) {
    let ui = unsafe { GetCurrentThreadId() };
    UI.store(ui, SeqCst);
    AGILE.store(agile != 0, SeqCst);
    eprintln!("ui {ui} agile={agile}");
}

#[no_mangle]
pub unsafe extern "C" fn publish(tab: i32, state: &Snapshot, text: *const u8, len: usize) {
    let tab = tab as usize;
    let page =
        Page { state: *state, value: String::from_utf8_lossy(std::slice::from_raw_parts(text, len)).into_owned() };
    let old = PAGES.lock().unwrap()[tab].replace(page.clone());
    let raise = |node, event: UIA_EVENT_ID| {
        let provider = Id { tab, node }.element();
        RAISING.store(event.0 as u32, SeqCst);
        eprintln!("raise {} tab={tab} node={node}", event.0);
        let result = UiaRaiseAutomationEvent(&provider, event);
        RAISING.store(0, SeqCst);
        eprintln!("returned {} {result:?}", event.0);
    };
    if state.focus > 0 && old.as_ref().map(|p| p.state.focus) != Some(state.focus) {
        raise(state.focus as usize, UIA_AutomationFocusChangedEventId);
    }
    if old.is_some_and(|p| p.value != page.value) {
        raise(DOC, UIA_Text_TextChangedEventId);
    }
}

#[no_mangle]
pub unsafe extern "C" fn answer(tab: i32, hwnd: HWND, w: WPARAM, l: LPARAM) -> LRESULT {
    eprintln!("WM_GETOBJECT {} tab={tab} {hwnd:?}", GetCurrentThreadId());
    let root = Id { tab: tab as usize, node: HOST }.element();
    UiaReturnRawElementProvider(hwnd, w, l, &root)
}

#[no_mangle]
pub unsafe extern "C" fn forget_page(tab: i32, hwnd: HWND) {
    PAGES.lock().unwrap()[tab as usize] = None;
    eprintln!("closed tab={tab} ui={}", GetCurrentThreadId());
    UiaReturnRawElementProvider(hwnd, WPARAM(0), LPARAM(0), None);
}

fn array(
    kind: VARENUM,
    len: usize,
    mut insert: impl FnMut(*mut SAFEARRAY, i32) -> Result<()>,
) -> Result<*mut SAFEARRAY> {
    unsafe {
        let a = SafeArrayCreateVector(kind, 0, len as u32);
        if a.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        for i in 0..len as i32 {
            if let Err(error) = insert(a, i) {
                let _ = SafeArrayDestroy(a);
                return Err(error);
            }
        }
        Ok(a)
    }
}

fn objects<T: Interface>(items: &[T]) -> Result<*mut SAFEARRAY> {
    array(VT_UNKNOWN, items.len(), |a, i| unsafe { SafeArrayPutElement(a, &i, items[i as usize].as_raw()) })
}

fn hit(page: &Page, x: f64, y: f64) -> Option<usize> {
    (DOC..=FIELD).rev().find(|&i| {
        let r = page.state.rect[i];
        page.state.visible != 0
            && x >= r.left as f64
            && x < r.right as f64
            && y >= r.top as f64
            && y < r.bottom as f64
    })
}

// A successful COM call with a null interface maps to Error::empty() in windows-rs.
fn absent<T>() -> Result<T> {
    Err(Error::empty())
}

macro_rules! providers {
    ($module:ident, $agile:tt) => {
        mod $module {
            use super::*;
            #[implement(IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot, Agile = $agile)]
            struct Root(Id);
            #[implement(IRawElementProviderSimple, IRawElementProviderFragment, Agile = $agile)]
            struct Item(Id);
            #[implement(ITextProvider, Agile = $agile)]
            struct Text(Id);
            #[implement(ITextRangeProvider, Agile = $agile)]
            struct Span(Id);
            #[implement(IInvokeProvider, Agile = $agile)]
            struct Invoke(Id);
            #[implement(IValueProvider, Agile = $agile)]
            struct Value(Id);
            include!("interfaces.rs");
        }
    };
}
providers!(apartment, false);
providers!(agile, true);
