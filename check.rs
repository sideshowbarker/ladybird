#![allow(non_snake_case, non_upper_case_globals)]
use serde_json::Value;
use std::{
    fs::{self, File},
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        System::Com::*,
        UI::{Accessibility::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

type Element = IUIAutomationElement;
type Range = IUIAutomationTextRange;
const PARA: &str = "Read seeds before planting.";
const CONTENT: [&str; 5] = ["Page", "Garden", PARA, "seeds", "Notes"];

fn check(ok: bool, what: &str, evidence: impl std::fmt::Display) {
    println!("{} {what} | {evidence}", if ok { "PASS" } else { "FAIL" });
}

fn pause(ms: u64) {
    sleep(Duration::from_millis(ms));
}

unsafe fn name(e: &Element) -> String {
    e.CurrentName().map(|s| s.to_string()).unwrap_or_else(|err| format!("{:?}", err.code()))
}

unsafe fn describe(e: &Element) -> String {
    format!(
        "{} {:?} id={} framework={} hwnd={:?} bounds={:?}",
        e.CurrentControlType().unwrap_or_default().0,
        name(e),
        e.CurrentAutomationId().unwrap_or_default(),
        e.CurrentFrameworkId().unwrap_or_default(),
        e.CurrentNativeWindowHandle().unwrap_or_default(),
        e.CurrentBoundingRectangle().ok()
    )
}

unsafe fn same(uia: &IUIAutomation, a: &Element, b: &Element) -> bool {
    uia.CompareElements(a, b).is_ok_and(|v| v.as_bool())
}

struct Tree<'a> {
    uia: &'a IUIAutomation,
    walker: IUIAutomationTreeWalker,
    nodes: Vec<(usize, Element)>,
    errors: Vec<String>,
    verify: bool,
}

impl Tree<'_> {
    unsafe fn edge(&mut self, label: &str, got: Result<Element>, wanted: Option<&Element>) {
        let ok = match (&got, wanted) {
            (Ok(a), Some(b)) => same(self.uia, a, b),
            (Err(e), None) => e.code().0 == 0,
            _ => false,
        };
        if !ok {
            self.errors.push(format!(
                "{label} expected {:?}, got {:?}",
                wanted.map(|e| name(e)),
                got.map(|e| name(&e))
            ));
        }
    }

    unsafe fn visit(&mut self, e: &Element, depth: usize) {
        println!("{}{}", "  ".repeat(depth), describe(e));
        self.nodes.push((depth, e.clone()));
        if depth > 64 || self.nodes.len() >= 2000 {
            self.errors.push("tree traversal limit".into());
            return;
        }
        let mut next = self.walker.GetFirstChildElement(e);
        let mut previous = None;
        while let Ok(child) = next {
            if self.nodes.len() >= 2000 {
                return;
            }
            if self.verify {
                self.edge(&format!("parent of {}", name(&child)), self.walker.GetParentElement(&child), Some(e));
                self.edge(
                    &format!("previous of {}", name(&child)),
                    self.walker.GetPreviousSiblingElement(&child),
                    previous.as_ref(),
                );
            }
            self.visit(&child, depth + 1);
            next = self.walker.GetNextSiblingElement(&child);
            previous = Some(child);
        }
        if let Err(err) = next {
            if err.code().0 != 0 {
                self.errors.push(format!("walking {}: {err:?}", name(e)));
            }
        }
        if self.verify {
            self.edge(&format!("last of {}", name(e)), self.walker.GetLastChildElement(e), previous.as_ref());
        }
    }

    unsafe fn find(&self, target: &str) -> Option<&Element> {
        let tab = matches!(target, "One" | "Two");
        self.nodes
            .iter()
            .map(|(_, e)| e)
            .find(|e| name(e) == target && (!tab || e.CurrentControlType().ok() == Some(UIA_TabItemControlTypeId)))
    }
}

unsafe fn tree<'a>(uia: &'a IUIAutomation, root: &Element, control: bool, verify: bool) -> Result<Tree<'a>> {
    let walker = if control { uia.ControlViewWalker()? } else { uia.RawViewWalker()? };
    let mut t = Tree { uia, walker, nodes: vec![], errors: vec![], verify };
    t.visit(root, 0);
    Ok(t)
}

unsafe fn text_pattern(doc: &Element) -> Result<IUIAutomationTextPattern> {
    doc.GetCurrentPatternAs(UIA_TextPatternId)
}

unsafe fn children(r: &Range) -> Result<Vec<Element>> {
    let a = r.GetChildren()?;
    (0..a.Length()?).map(|i| a.GetElement(i)).collect()
}

unsafe fn range_check(uia: &IUIAutomation, doc: &Element) -> Result<Range> {
    let pattern = text_pattern(doc)?;
    let range = pattern.DocumentRange()?;
    let nodes = children(&range)?;
    let names: Vec<_> = nodes.iter().map(|e| name(e)).collect();
    let text = range.GetText(-1)?.to_string();
    check(
        names == ["Garden", PARA, "Notes"] && text.contains(PARA),
        "DocumentRange",
        format!("{text:?} children={names:?}"),
    );
    let paragraph = nodes.iter().find(|e| name(e) == PARA).ok_or(E_FAIL)?;
    let pr = pattern.RangeFromChild(paragraph)?;
    let links = children(&pr)?;
    let link = links.first().ok_or(E_FAIL)?;
    let lr = pattern.RangeFromChild(link)?;
    let parent = lr.GetEnclosingElement()?;
    check(
        links.len() == 1
            && name(link) == "seeds"
            && pr.GetText(-1)?.to_string() == PARA
            && lr.GetText(-1)?.to_string() == "seeds"
            && same(uia, &parent, link)
            && same(uia, &pr.GetEnclosingElement()?, paragraph),
        "paragraph.GetChildren / RangeFromChild / GetEnclosingElement",
        format!("paragraph={:?} link={:?} enclosing={}", pr.GetText(-1)?, lr.GetText(-1)?, describe(&parent)),
    );
    Ok(range)
}

unsafe fn chrome(uia: &IUIAutomation, hwnd: HWND) -> Result<()> {
    let root = uia.ElementFromHandle(hwnd)?;
    let t = tree(uia, &root, false, false)?;
    check(t.errors.is_empty(), "Chrome raw tree", format!("{} nodes {:?}", t.nodes.len(), t.errors));
    let mut docs = 0;
    for (i, (depth, doc)) in t.nodes.iter().enumerate() {
        if doc.CurrentControlType().ok() != Some(UIA_DocumentControlTypeId) {
            continue;
        }
        let pattern = match text_pattern(doc) {
            Ok(p) => p,
            Err(e) => {
                println!("NOT RUN DocumentRange {} | {e:?}", name(doc));
                continue;
            }
        };
        docs += 1;
        let range = match pattern.DocumentRange() {
            Ok(r) => r,
            Err(e) => {
                println!("FAIL DocumentRange {} | {e:?}", name(doc));
                continue;
            }
        };
        let text = range.GetText(-1).map(|x| x.to_string());
        println!("Document {:?} DocumentRange={text:?}", name(doc));
        if let Ok(s) = &text {
            for sentence in ["Pears ripen in July.", "Apples ripen in October."] {
                println!("  {:?} includes {sentence:?} = {}", name(doc), s.contains(sentence));
            }
        }
        let dump = |r: Result<Range>| {
            r.and_then(|r| children(&r)).map(|v| v.iter().map(|e| describe(e)).collect::<Vec<_>>())
        };
        println!("  DocumentRange.GetChildren = {:?}", dump(Ok(range)));
        for (_, child) in t.nodes[i + 1..].iter().take_while(|(d, _)| d > depth) {
            let role = child.CurrentAriaRole().unwrap_or_default().to_string();
            if matches!(role.as_str(), "paragraph" | "iframe" | "document" | "generic" | "group")
                || matches!(
                    child.CurrentControlType().ok(),
                    Some(UIA_GroupControlTypeId | UIA_DocumentControlTypeId | UIA_PaneControlTypeId)
                )
                || ["Same frame", "Cross frame", "Outer paragraph"].contains(&name(child).as_str())
            {
                println!(
                    "  {:?} {role} RangeFromChild.GetChildren = {:?}",
                    name(child),
                    dump(pattern.RangeFromChild(child))
                );
            }
        }
    }
    check(docs > 0, "Chrome documents with Text", docs);
    Ok(())
}

static EVENTS: Mutex<Vec<(i32, String)>> = Mutex::new(Vec::new());
#[implement(IUIAutomationFocusChangedEventHandler, IUIAutomationEventHandler)]
struct Listener;

impl IUIAutomationFocusChangedEventHandler_Impl for Listener_Impl {
    fn HandleFocusChangedEvent(&self, sender: Ref<Element>) -> Result<()> {
        unsafe {
            let e = sender.ok()?;
            let id = e.CurrentProcessId()?;
            let n = name(e);
            println!("focus callback {}", describe(e));
            EVENTS.lock().unwrap().push((id, n));
        }
        Ok(())
    }
}
impl IUIAutomationEventHandler_Impl for Listener_Impl {
    fn HandleAutomationEvent(&self, sender: Ref<Element>, _: UIA_EVENT_ID) -> Result<()> {
        unsafe {
            let e = sender.ok()?;
            let text = text_pattern(e)?.DocumentRange()?.GetText(-1)?.to_string();
            println!("text callback {:?} {text:?}", name(e));
            EVENTS.lock().unwrap().push((-1, text));
        }
        Ok(())
    }
}

unsafe fn send(input: Vec<INPUT>) {
    if SendInput(&input, std::mem::size_of::<INPUT>() as i32) != input.len() as u32 {
        println!("FAIL SendInput | {:?}", Error::from_thread());
    }
}

unsafe fn keys(keys: &[VIRTUAL_KEY]) {
    let mut input = vec![];
    for (&key, up) in keys.iter().map(|k| (k, false)).chain(keys.iter().rev().map(|k| (k, true))) {
        let ki = KEYBDINPUT {
            wVk: key,
            wScan: MapVirtualKeyW(key.0 as u32, MAPVK_VK_TO_VSC) as u16,
            dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
            ..Default::default()
        };
        input.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } });
    }
    send(input);
}

fn center(r: [i32; 4]) -> POINT {
    POINT { x: (r[0] + r[2]) / 2, y: (r[1] + r[3]) / 2 }
}

unsafe fn mouse(r: [i32; 4], wheel: bool) -> Result<()> {
    let p = center(r);
    SetCursorPos(p.x, p.y)?;
    pause(80);
    let input = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                mouseData: if wheel { -120i32 as u32 } else { 0 },
                ..Default::default()
            },
        },
    };
    send(if wheel {
        vec![input(MOUSEEVENTF_WHEEL)]
    } else {
        vec![input(MOUSEEVENTF_LEFTDOWN), input(MOUSEEVENTF_LEFTUP)]
    });
    Ok(())
}

struct Run {
    prefix: String,
    child: Child,
    control: bool,
    trace: Vec<Value>,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

impl Run {
    fn state(&self) -> Value {
        fs::read_to_string(format!("{}.jsonl", self.prefix))
            .unwrap_or_default()
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str(line).ok())
            .unwrap_or(Value::Null)
    }

    fn wait(&self, key: &str, value: Value) -> Value {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            pause(60);
            let state = self.state();
            if state[key] == value || Instant::now() >= end {
                return state;
            }
        }
    }

    fn record(&mut self, label: &str, key: &str, value: Value) {
        let s = self.wait(key, value.clone());
        check(s[key] == value, label, format!("app {key}={} expected={value}", s[key]));
        self.trace.push(serde_json::json!([
            label,
            s["tab"],
            s["count"],
            s["focus"],
            s["address"],
            s["value"],
            s["clicks"],
            s["wheel"],
            s["chosen"]
        ]));
    }

    unsafe fn focus(
        &mut self,
        uia: &IUIAutomation,
        label: &str,
        target: &str,
        combo: &[VIRTUAL_KEY],
    ) -> Result<()> {
        EVENTS.lock().unwrap().clear();
        if combo.is_empty() {
            mouse(rect(&self.state(), target)?, false)?;
        } else {
            keys(combo);
        }
        self.record(label, "focus", target.into());
        let end = Instant::now() + Duration::from_secs(2);
        while !EVENTS.lock().unwrap().iter().any(|(_, n)| n == target) && Instant::now() < end {
            pause(40);
        }
        pause(120);
        let focused = uia.GetFocusedElement().map(|e| (e.CurrentProcessId().unwrap_or_default(), name(&e)));
        let events = EVENTS.lock().unwrap().clone();
        let expected = (self.child.id() as i32, target.to_owned());
        let actual = self.state()["focus"].clone();
        let evidence = format!("app={actual} GetFocusedElement={focused:?} events={events:?}");
        if self.control && ["Notes", "seeds"].contains(&target) {
            println!("NOT RUN {label} UIA | hand-painted control has no provider, {evidence}");
        } else {
            check(
                actual == target
                    && focused.as_ref().ok() == Some(&expected)
                    && events.iter().rev().find(|(id, _)| *id != -1) == Some(&expected),
                &format!("{label} UIA"),
                evidence,
            );
        }
        Ok(())
    }

    fn shot(&self, label: &str, baseline: &str) -> Result<()> {
        let r = rect(&self.state(), "client")?;
        let file = format!("{}-{label}.bmp", self.prefix);
        let mut ps = Command::new("powershell")
            .args(["-NoProfile", "-File", "screenshot.ps1", &file])
            .args(r.map(|v| v.to_string()))
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(12);
        while ps.try_wait().unwrap().is_none() && Instant::now() < end {
            pause(50);
        }
        let _ = ps.kill();
        let data = fs::read(&file).unwrap_or_default();
        if self.control {
            check(!data.is_empty(), &format!("qt-only screenshot {label}"), data.len());
            return Ok(());
        }
        let other = fs::read(format!("{baseline}-{label}.bmp")).unwrap_or_default();
        let diff = data.iter().zip(&other).filter(|(a, b)| a != b).count() + data.len().abs_diff(other.len());
        check(
            !data.is_empty() && diff == 0,
            &format!("client screenshot {label}"),
            format!("{} bytes, {diff} bytes differ from qt-only", data.len()),
        );
        Ok(())
    }
}

fn rect(s: &Value, key: &str) -> Result<[i32; 4]> {
    serde_json::from_value(s["rect"][key].clone()).map_err(|_| E_FAIL.into())
}

fn handle(s: &Value, key: &str) -> HWND {
    HWND(s[key].as_u64().unwrap_or(0) as _)
}

unsafe fn positions(t: &Tree, s: &Value, control: bool) -> Result<()> {
    if !control {
        let mut native = RECT::default();
        let expected = rect(s, "Page")?;
        let got = GetWindowRect(handle(s, "host"), &mut native)
            .map(|_| [native.left, native.top, native.right, native.bottom]);
        check(
            got.as_ref().ok() == Some(&expected),
            "native page window",
            format!("app={expected:?} HWND={got:?}"),
        );
    }
    for target in [
        "Back", "Menu", "Address", "One", "Two", "Tools", "tabs", "PageHost", "Page", "Garden", PARA, "seeds",
        "Notes",
    ] {
        if control && (CONTENT.contains(&target) || target == "PageHost") {
            continue;
        }
        let wanted = rect(s, target)?;
        let element = if target == "tabs" {
            t.nodes.iter().map(|(_, e)| e).find(|e| e.CurrentControlType().ok() == Some(UIA_TabControlTypeId))
        } else {
            t.find(target)
        };
        let actual =
            element.and_then(|e| e.CurrentBoundingRectangle().ok()).map(|r| [r.left, r.top, r.right, r.bottom]);
        check(actual == Some(wanted), &format!("bounds {target}"), format!("app={wanted:?} UIA={actual:?}"));
        let point = center(wanted);
        let hit = t.uia.ElementFromPoint(point);
        let inner = match target {
            "PageHost" => t.find("Page"),
            "Tools" => t.find("Address"),
            "tabs" => ["One", "Two"].iter().find_map(|n| {
                let [left, _, right, _] = rect(s, n).ok()?;
                (left <= point.x && point.x < right).then(|| t.find(n)).flatten()
            }),
            _ => element,
        };
        check(
            inner.zip(hit.as_ref().ok()).is_some_and(|(a, b)| same(t.uia, a, b)),
            &format!("point {target}"),
            format!("{point:?} hit={:?}", hit.map(|e| describe(&e))),
        );
    }
    Ok(())
}

unsafe fn inspect(uia: &IUIAutomation, s: &Value, control: bool, stage: &str) -> Result<()> {
    let root = uia.ElementFromHandle(handle(s, "window"))?;
    let mut native = RECT::default();
    GetWindowRect(handle(s, "window"), &mut native)?;
    let got = root.CurrentBoundingRectangle();
    check(got.as_ref().ok() == Some(&native), "window bounds", format!("HWND={native:?} UIA={got:?}"));
    for filtered in [false, true] {
        let view = if filtered { "control" } else { "raw" };
        println!("--- {stage} {view} ---");
        let t = tree(uia, &root, filtered, true)?;
        let docs: Vec<_> = t
            .nodes
            .iter()
            .filter(|(_, e)| e.CurrentControlType().ok() == Some(UIA_DocumentControlTypeId))
            .collect();
        let counts = CONTENT.map(|n| t.nodes.iter().filter(|(_, e)| name(e) == n).count());
        let current = docs.first().map(|(_, e)| e.CurrentAutomationId().unwrap_or_default().to_string());
        let expected = format!("tab{}-1", s["tab"]);
        let ok = if control {
            docs.is_empty() && counts == [0; 5]
        } else {
            docs.len() == 1 && counts == [1; 5] && current.as_ref() == Some(&expected)
        };
        check(
            ok,
            &format!("{view} page count from window"),
            format!("documents={} content={counts:?} current={current:?} expected={expected}", docs.len()),
        );
        if !control {
            let host = handle(s, "host");
            let twins = t.nodes.iter().filter(|(_, e)| e.CurrentNativeWindowHandle().ok() == Some(host)).count();
            check(twins == 1, &format!("{view} elements for the page's window"), twins);
        }
        check(
            t.errors.is_empty(),
            &format!("{view} parents and siblings"),
            format!("{} nodes {:?}", t.nodes.len(), t.errors),
        );
        if !filtered {
            positions(&t, s, control)?;
        }
    }
    Ok(())
}

unsafe fn direct_doc(uia: &IUIAutomation, s: &Value) -> Result<Element> {
    let host = uia.ElementFromHandle(handle(s, "host"))?;
    println!("--- direct HWND probe ---");
    let t = tree(uia, &host, false, false)?;
    t.find("Page").cloned().ok_or_else(|| E_FAIL.into())
}

unsafe fn actions(uia: &IUIAutomation, s: &Value, run: &Run) -> Result<()> {
    let host = uia.ElementFromHandle(handle(s, "host"))?;
    let t = tree(uia, &host, false, false)?;
    let link = t.find("seeds").ok_or(E_FAIL)?;
    let edit = t.find("Notes").ok_or(E_FAIL)?;
    let invoke: IUIAutomationInvokePattern = link.GetCurrentPatternAs(UIA_InvokePatternId)?;
    invoke.Invoke()?;
    let state = run.wait("clicks", 2.into());
    check(state["clicks"] == 2, "Invoke link", state["clicks"].clone());
    edit.SetFocus()?;
    let state = run.wait("focus", "Notes".into());
    check(state["focus"] == "Notes", "SetFocus field", state["focus"].clone());
    let value: IUIAutomationValuePattern = edit.GetCurrentPatternAs(UIA_ValuePatternId)?;
    value.SetValue(&BSTR::from("lime"))?;
    let state = run.wait("value", "lime".into());
    let got = value.CurrentValue()?.to_string();
    check(state["value"] == "lime" && got == "lime", "Value field", got);
    Ok(())
}

unsafe fn held(uia: &IUIAutomation, s: &Value) -> Result<(Element, Range)> {
    let doc = direct_doc(uia, s)?;
    let range = text_pattern(&doc)?.DocumentRange()?;
    let _ = range.GetText(-1)?;
    Ok((doc, range))
}

unsafe fn stale(objects: &Result<(Element, Range)>, stage: &str) {
    let (doc, range) = match objects {
        Ok(pair) => pair,
        Err(e) => {
            println!("NOT RUN held objects {stage} | {e:?}");
            return;
        }
    };
    for (which, result) in [("element", doc.CurrentName()), ("range", range.GetText(-1))] {
        let failed = result
            .as_ref()
            .err()
            .is_some_and(|e| !matches!(e.code().0 as u32, UIA_E_TIMEOUT | 0x800705b4 | 0x8001011f));
        check(failed, &format!("held {which} after {stage}"), format!("{result:?}"));
    }
}

fn threads(prefix: &str, agile: bool) {
    let bytes = fs::read(format!("{prefix}.log")).unwrap_or_default();
    let log = String::from_utf8_lossy(&bytes);
    let calls: Vec<_> = log.lines().filter(|l| l.starts_with("call ")).collect();
    let ui = log.lines().find(|l| l.starts_with("ui ")).and_then(|l| l.split_whitespace().nth(1));
    let requests: Vec<_> = log.lines().filter(|l| l.starts_with("WM_GETOBJECT ")).collect();
    check(
        ui.is_some() && !requests.is_empty() && requests.iter().all(|l| l.split_whitespace().nth(1) == ui),
        "WM_GETOBJECT on UI thread",
        format!("ui={ui:?} requests={}", requests.len()),
    );
    let wrong: Vec<_> =
        calls.iter().filter(|l| l.split_whitespace().nth(1) != ui || l.split_whitespace().nth(2) != ui).collect();
    let ranges = calls.iter().filter(|l| l.contains("range.")).count();

    let closing = log
        .split_once("closed tab=")
        .map_or(0, |(_, tail)| tail.lines().filter(|l| l.starts_with("call ")).count());
    let evidence = format!(
        "agile={agile} total={} ranges={ranges} off-UI={} after first close={closing} first={:?}",
        calls.len(),
        wrong.len(),
        wrong.first()
    );
    check(
        ranges > 0 && (agile || wrong.is_empty()),
        if agile { "agile observation" } else { "all provider calls on UI thread" },
        evidence,
    );
    for (label, id) in [("focus", UIA_AutomationFocusChangedEventId), ("text", UIA_Text_TextChangedEventId)] {
        let tag = format!("raising={}", id.0);
        let nested = calls.iter().filter(|l| l.contains(&tag)).count();
        if nested == 0 {
            println!("NOT RUN synchronous reentry {label} | no calls inside UiaRaiseAutomationEvent");
        } else {
            check(true, &format!("calls during {label} dispatch"), nested);
        }
    }
}

unsafe fn exercise(uia: &IUIAutomation, run: &mut Run, baseline: &str, agile: bool, scale: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(15);
    while run.state().is_null() && Instant::now() < end {
        if let Some(exit) = run.child.try_wait().unwrap() {
            println!("FAIL startup | {exit}");
            return Err(E_FAIL.into());
        }
        pause(100);
    }
    let first = run.state();
    if first.is_null() {
        return Err(E_FAIL.into());
    }
    let hwnd = handle(&first, "window");
    let _ = SetForegroundWindow(hwnd);
    SetCursorPos(2, 2)?;
    pause(400);
    println!("app {first}");
    check(
        first["scale"].as_f64() == scale.parse::<f64>().ok(),
        "scale",
        format!("Windows DPI={} QT_SCALE_FACTOR={scale} effective={}", first["dpi"], first["scale"]),
    );
    if scale == "1.5" {
        println!("NOT RUN Windows 150% | QT_SCALE_FACTOR=1.5 scales Qt only");
    }
    println!("NOT RUN real IME composition | no installed input method assumed");
    run.shot("start", baseline)?;
    if let Err(e) = inspect(uia, &first, run.control, "initial") {
        println!("FAIL initial trees | {e:?}");
    }
    let focus: IUIAutomationFocusChangedEventHandler = Listener.into();
    let text: IUIAutomationEventHandler = Listener.into();
    if let Err(e) = uia.AddFocusChangedEventHandler(None, &focus) {
        println!("FAIL focus subscription | {e:?}");
    }
    if !run.control {
        match direct_doc(uia, &first) {
            Ok(doc) => {
                if let Err(e) = range_check(uia, &doc) {
                    println!("FAIL text ranges | {e:?}");
                }
                if let Err(e) = uia.AddAutomationEventHandler(
                    UIA_Text_TextChangedEventId,
                    &doc,
                    TreeScope_Element,
                    None,
                    &text,
                ) {
                    println!("FAIL text subscription | {e:?}");
                }
            }
            Err(e) => println!("FAIL direct page | {e:?}"),
        }
    }
    SetWindowPos(hwnd, None, 108, 92, 0, 0, SWP_NOSIZE | SWP_NOZORDER)?;
    pause(400);
    let moved = run.state();
    check(first["rect"]["Page"] != moved["rect"]["Page"], "move window", moved["rect"]["Page"].clone());
    if let Err(e) = inspect(uia, &moved, run.control, "moved") {
        println!("FAIL moved trees | {e:?}");
    }

    run.focus(uia, "click toolbar", "Address", &[])?;
    keys(&[VK_A]);
    keys(&[VK_B]);
    run.record("type in address", "address", "ab".into());
    keys(&[VK_CONTROL, VK_I]);
    run.record("Qt input method in address", "address", "abあ".into());
    run.focus(uia, "Tab to page", "seeds", &[VK_TAB])?;
    run.focus(uia, "Tab in page", "Notes", &[VK_TAB])?;
    run.focus(uia, "Shift+Tab in page", "seeds", &[VK_SHIFT, VK_TAB])?;
    run.focus(uia, "Shift+Tab to toolbar", "Address", &[VK_SHIFT, VK_TAB])?;
    run.focus(uia, "F6 to page", "seeds", &[VK_F6])?;
    run.focus(uia, "F6 to toolbar", "Address", &[VK_F6])?;
    run.focus(uia, "click field", "Notes", &[])?;
    keys(&[VK_X]);
    keys(&[VK_Y]);
    run.record("type in field", "value", "xy".into());
    pause(500);
    if !run.control {
        let events = EVENTS.lock().unwrap().clone();
        check(
            events.iter().any(|(id, n)| *id == -1 && n.ends_with("xy")),
            "text callback read updated range",
            format!("{events:?}"),
        );
    }
    keys(&[VK_CONTROL, VK_I]);
    run.record("Qt input method in field", "value", "xyあ".into());
    run.focus(uia, "click toolbar from page", "Address", &[])?;
    run.focus(uia, "click link", "seeds", &[])?;
    run.record("activate link", "clicks", 1.into());
    mouse(rect(&run.state(), "Page")?, true)?;
    run.record("wheel over page", "wheel", 12.into());
    mouse(rect(&run.state(), "Menu")?, false)?;
    pause(500);
    run.shot("menu", baseline)?;
    if let Ok(r) = rect(&run.state(), "pick") {
        mouse(r, false)?;
    } else {
        keys(&[VK_ESCAPE]);
    }
    run.record("menu over page", "chosen", 1.into());
    mouse(rect(&run.state(), "Two")?, false)?;
    run.record("switch tab", "tab", 1.into());
    run.record("independent field", "value", "".into());
    pause(300);
    if let Err(e) = inspect(uia, &run.state(), run.control, "second tab") {
        println!("FAIL switched trees | {e:?}");
    }
    mouse(rect(&run.state(), "One")?, false)?;
    run.record("switch back", "tab", 0.into());
    run.record("field preserved", "value", "xyあ".into());
    pause(400);
    run.shot("edited", baseline)?;
    let trace = serde_json::to_string_pretty(&run.trace).unwrap();
    fs::write(format!("{}-input.json", run.prefix), &trace).unwrap();
    if !run.control {
        let reference = fs::read_to_string(format!("{baseline}-input.json")).unwrap_or_default();
        check(
            trace == reference,
            "input vs qt-only",
            format!("{} steps, see {}-input.json", run.trace.len(), run.prefix),
        );
        if let Err(e) = actions(uia, &run.state(), run) {
            println!("FAIL UIA actions | {e:?}");
        }
    }

    println!("Holding live objects across Ctrl+W");
    let before = if !run.control { Some(held(uia, &run.state())) } else { None };
    keys(&[VK_CONTROL, VK_W]);
    run.record("close tab", "count", 1.into());
    if let Some(pair) = &before {
        stale(pair, "tab close");
    }
    println!("Holding live objects across Alt+F4");
    let remaining = if !run.control { Some(held(uia, &run.state())) } else { None };
    keys(&[VK_MENU, VK_F4]);
    let end = Instant::now() + Duration::from_secs(6);
    let exit = loop {
        let exit = run.child.try_wait().unwrap();
        if exit.is_some() || Instant::now() >= end {
            break exit;
        }
        pause(60);
    };
    check(exit.is_some_and(|s| s.success()), "normal window exit", format!("{exit:?}"));
    if let Some(pair) = &before {
        stale(pair, "tab and window close");
    }
    if let Some(pair) = &remaining {
        stale(pair, "window close");
    }
    if !run.control {
        threads(&run.prefix, agile);
    }
    let _ = uia.RemoveAllEventHandlers();
    Ok(())
}

include!("probe.rs");

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        let settings: IUIAutomation2 = uia.cast()?;
        settings.SetConnectionTimeout(2500)?;
        settings.SetTransactionTimeout(3500)?;
        let mode = &args[1];
        if mode == "probe" {
            return probe(&uia);
        }
        if mode == "chrome" {
            return chrome(&uia, HWND(args[2].parse::<usize>().unwrap() as _));
        }
        let scale = &args[2];
        let agile = args.iter().any(|s| s == "--agile");
        let prefix = format!("results/{mode}-{scale}{}", if agile { "-agile" } else { "" });
        let baseline = format!("results/qt-only-{scale}");
        let mut cmd = Command::new("build/Release/page.exe");
        cmd.arg(mode)
            .env("QT_SCALE_FACTOR", scale)
            .stdout(Stdio::from(File::create(format!("{prefix}.jsonl")).unwrap()))
            .stderr(Stdio::from(File::create(format!("{prefix}.log")).unwrap()));
        if agile {
            cmd.arg("--agile");
        }
        let mut run = Run { prefix, child: cmd.spawn().unwrap(), control: mode == "qt-only", trace: vec![] };
        exercise(&uia, &mut run, &baseline, agile, scale)
    }
}
