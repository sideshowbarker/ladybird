use serde_json::json;
use std::io::{BufRead, Write};

static HISTORY: Mutex<Vec<Value>> = Mutex::new(Vec::new());

unsafe fn runtime_id(e: &Element) -> Result<Vec<i32>> {
    use windows::Win32::System::Ole::*;
    let array = e.GetRuntimeId()?;
    if array.is_null() {
        return Err(E_FAIL.into());
    }
    let read = || -> Result<Vec<i32>> {
        let bounds = SafeArrayGetLBound(array, 1)?..=SafeArrayGetUBound(array, 1)?;
        bounds
            .map(|i| {
                let mut value = 0i32;
                SafeArrayGetElement(array, &i, std::ptr::from_mut(&mut value).cast())?;
                Ok(value)
            })
            .collect()
    };
    let values = read();
    SafeArrayDestroy(array)?;
    values
}

unsafe fn text_probe(doc: &Element) -> Result<Value> {
    let pattern = text_pattern(doc)?;
    let pattern2: IUIAutomationTextPattern2 = doc.GetCurrentPatternAs(UIA_TextPattern2Id)?;
    let mut active = BOOL::default();
    let caret = pattern2.GetCaretRange(&mut active)?;
    let selection = pattern.GetSelection()?.GetElement(0)?;
    let visible = pattern.GetVisibleRanges()?.GetElement(0)?;
    let range = pattern.DocumentRange()?;
    let first = range.Clone()?;
    let start = TextPatternRangeEndpoint_Start;
    let end = TextPatternRangeEndpoint_End;
    first.MoveEndpointByRange(end, &first, start)?;
    let word = first.Clone()?;
    word.ExpandToEnclosingUnit(TextUnit_Word)?;
    word.Select()?;
    let selected = pattern
        .GetSelection()?
        .GetElement(0)?
        .Compare(&word)?
        .as_bool();
    selection.Select()?;
    let mut units = Vec::new();
    for unit in [
        TextUnit_Character,
        TextUnit_Word,
        TextUnit_Line,
        TextUnit_Paragraph,
        TextUnit_Document,
    ] {
        let r = first.Clone()?;
        let forward = r.MoveEndpointByUnit(end, unit, 1)?;
        let first_text = r.GetText(-1)?.to_string();
        let back = r.MoveEndpointByUnit(end, unit, -1)?;
        let equal = r.Compare(&first)?.as_bool();
        r.ExpandToEnclosingUnit(unit)?;
        let expanded = r.GetText(-1)?.to_string();
        let next = r.Move(unit, 1)?;
        let next_text = r.GetText(-1)?.to_string();
        units.push(json!([
            unit.0, forward, first_text, back, equal, expanded, next, next_text
        ]));
    }
    let mut blocks = Vec::new();
    for child in children(&range)? {
        let r = pattern.RangeFromChild(&child)?;
        let style = i32::try_from(&r.GetAttributeValue(UIA_StyleIdAttributeId)?)?;
        blocks.push(json!([
            name(&child),
            r.GetText(-1)?.to_string(),
            name(&r.GetEnclosingElement()?),
            style
        ]));
    }
    Ok(json!({
        "selected":selected,
        "selection":selection.GetText(-1)?.to_string(),
        "caret":caret.CompareEndpoints(start, &caret, end)?,
        "active":active.as_bool(),
        "visible":visible.GetText(-1)?.to_string(),
        "units":units, "blocks":blocks,
    }))
}

unsafe fn properties(e: &Element) -> Value {
    json!({
        "name": name(e),
        "runtime":runtime_id(e).ok(),
        "type": e.CurrentControlType().unwrap_or_default().0,
        "id": e.CurrentAutomationId().unwrap_or_default().to_string(),
        "framework": e.CurrentFrameworkId().unwrap_or_default().to_string(),
        "pid": e.CurrentProcessId().unwrap_or_default(),
        "hwnd": e.CurrentNativeWindowHandle().unwrap_or_default().0 as usize,
        "rect": e.CurrentBoundingRectangle().ok().map(|r| [r.left, r.top, r.right, r.bottom]),
    })
}

#[implement(IUIAutomationFocusChangedEventHandler)]
struct Recorder;

impl IUIAutomationFocusChangedEventHandler_Impl for Recorder_Impl {
    fn HandleFocusChangedEvent(&self, sender: Ref<Element>) -> Result<()> {
        let mut event = unsafe { properties(sender.ok()?) };
        event["time"] = json!(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64);
        println!("focus {event}");
        HISTORY.lock().unwrap().push(event);
        Ok(())
    }
}

struct Held {
    doc: Element,
    span: Option<Range>,
}

unsafe fn query(uia: &IUIAutomation, request: &Value, held: &mut Option<Held>) -> Result<Value> {
    match request["op"].as_str().unwrap() {
        "clear" => {
            HISTORY.lock().unwrap().clear();
            Ok(Value::Null)
        }
        "focus" => {
            let current = uia.GetFocusedElement().map(|e| properties(&e)).ok();
            let events = std::mem::take(&mut *HISTORY.lock().unwrap());
            Ok(json!({"current":current, "events":events}))
        }
        "stale" => {
            let pair = held.as_ref().ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let status = |v: Result<BSTR>| v.err().map(|e| format!("{:08x}", e.code().0 as u32));
            Ok(
                json!({"hasRange":pair.span.is_some(), "element":status(pair.doc.CurrentName()),"range":pair.span.as_ref().and_then(|r|status(r.GetText(-1)))}),
            )
        }
        "hit" => {
            let p = POINT {
                x: request["x"].as_i64().unwrap() as _,
                y: request["y"].as_i64().unwrap() as _,
            };
            Ok(properties(&uia.ElementFromPoint(p)?))
        }
        _ => {
            let window = HWND(request["window"].as_u64().unwrap() as usize as _);
            let root = uia.ElementFromHandle(window)?;
            let t = tree(
                uia,
                &root,
                request["control"] == true,
                request["verify"] == true,
            )?;
            let mut nodes = Vec::new();
            for (depth, e) in &t.nodes {
                let mut row = properties(e);
                row["depth"] = json!(depth);
                if e.CurrentControlType().ok() == Some(UIA_DocumentControlTypeId) {
                    let span = text_pattern(e).and_then(|p| p.DocumentRange()).ok();
                    row["text"] = json!(span
                        .as_ref()
                        .and_then(|r| r.GetText(-1).ok())
                        .map(|v| v.to_string()));
                    if request["textProbe"] == true {
                        row["probe"] =
                            text_probe(e).unwrap_or_else(|err| json!({"error":format!("{err:?}")}));
                    }
                    if request["hold"] == true {
                        *held = Some(Held {
                            doc: e.clone(),
                            span,
                        });
                    }
                }
                nodes.push(row);
            }
            Ok(json!({"nodes":nodes, "errors":t.errors}))
        }
    }
}

unsafe fn probe(uia: &IUIAutomation) -> Result<()> {
    let listener: IUIAutomationFocusChangedEventHandler = Recorder.into();
    uia.AddFocusChangedEventHandler(None, &listener)?;
    let mut held = None;
    for command in std::io::stdin()
        .lock()
        .lines()
        .map_while(std::result::Result::ok)
    {
        let request: Value = serde_json::from_str(&command).unwrap();
        if request["hold"] == true {
            held = None;
        }
        let answer =
            query(uia, &request, &mut held).unwrap_or_else(|e| json!({"error":format!("{e:?}")}));
        println!("REPLY {answer}");
        std::io::stdout().flush().unwrap();
    }
    uia.RemoveFocusChangedEventHandler(&listener)?;
    Ok(())
}
