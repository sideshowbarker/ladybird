pub(super) fn element(id: Id) -> IRawElementProviderSimple {
    if id.node == HOST {
        Root(id).into()
    } else {
        Item(id).into()
    }
}

macro_rules! fragment {
    ($ty:ty) => {
        impl IRawElementProviderSimple_Impl for $ty {
            fn ProviderOptions(&self) -> Result<ProviderOptions> {
                self.0.read("ProviderOptions")?;
                Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
            }
            fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
                self.0.read("GetPatternProvider")?;
                match (self.0.node, pattern) {
                    (DOC, UIA_TextPatternId) => ITextProvider::from(Text(self.0)).cast(),
                    (LINK, UIA_InvokePatternId) => IInvokeProvider::from(Invoke(self.0)).cast(),
                    (FIELD, UIA_ValuePatternId) => IValueProvider::from(Value(self.0)).cast(),
                    _ => absent(),
                }
            }
            fn GetPropertyValue(&self, key: UIA_PROPERTY_ID) -> Result<VARIANT> {
                let p = self.0.read("GetPropertyValue")?;
                let n = self.0.node;
                Ok(match key {
                    UIA_ControlTypePropertyId => TYPES[n].0.into(),
                    UIA_NamePropertyId => NAMES[n].into(),
                    UIA_AutomationIdPropertyId => BSTR::from(format!("tab{}-{}", self.0.tab, n).as_str()).into(),
                    UIA_HeadingLevelPropertyId if n == HEADING => HeadingLevel1.0.into(),
                    UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId | UIA_IsEnabledPropertyId => {
                        true.into()
                    }
                    UIA_HasKeyboardFocusPropertyId => (n != HOST && p.state.focus == n as i32).into(),
                    UIA_IsKeyboardFocusablePropertyId => matches!(n, LINK | FIELD).into(),
                    UIA_IsOffscreenPropertyId => (p.state.visible == 0).into(),
                    _ => VARIANT::default(),
                })
            }
            fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
                let p = self.0.read("HostRawElementProvider")?;
                if self.0.node != HOST {
                    return absent();
                }
                unsafe { UiaHostProviderFromHwnd(HWND(p.state.hwnd as _)) }
            }
        }

        impl IRawElementProviderFragment_Impl for $ty {
            fn Navigate(&self, dir: NavigateDirection) -> Result<IRawElementProviderFragment> {
                let p = self.0.read("Navigate")?;
                let n = self.0.node;
                let siblings = CHILDREN[PARENT[n]];
                let index = siblings.iter().position(|&i| i == n);
                let next = match dir {
                    NavigateDirection_Parent if n != HOST => Some(&PARENT[n]),
                    NavigateDirection_FirstChild if p.state.visible != 0 => CHILDREN[n].first(),
                    NavigateDirection_LastChild if p.state.visible != 0 => CHILDREN[n].last(),
                    NavigateDirection_NextSibling => index.and_then(|i| siblings.get(i + 1)),
                    NavigateDirection_PreviousSibling => {
                        index.and_then(|i| i.checked_sub(1)).and_then(|i| siblings.get(i))
                    }
                    _ => None,
                };
                match next {
                    Some(&node) => element(self.0.at(node)).cast(),
                    None => absent(),
                }
            }
            fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
                self.0.read("GetRuntimeId")?;
                if self.0.node == HOST {
                    return Ok(std::ptr::null_mut());
                }
                let id = [UiaAppendRuntimeId as i32, self.0.tab as i32, self.0.node as i32];
                array(VT_I4, id.len(), |a, i| unsafe {
                    SafeArrayPutElement(a, &i, std::ptr::from_ref(&id[i as usize]).cast())
                })
            }
            fn BoundingRectangle(&self) -> Result<UiaRect> {
                let r = self.0.read("BoundingRectangle")?.state.rect[self.0.node];
                Ok(UiaRect {
                    left: r.left.into(),
                    top: r.top.into(),
                    width: (r.right - r.left).into(),
                    height: (r.bottom - r.top).into(),
                })
            }
            fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
                self.0.read("GetEmbeddedFragmentRoots")?;
                Ok(std::ptr::null_mut())
            }
            fn SetFocus(&self) -> Result<()> {
                self.0.read("SetFocus")?;
                self.0.action(0, "");
                Ok(())
            }
            fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
                self.0.read("FragmentRoot")?;
                element(self.0.at(HOST)).cast()
            }
        }
    };
}
fragment!(Root_Impl);
fragment!(Item_Impl);

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        match hit(&self.0.read("ElementProviderFromPoint")?, x, y) {
            Some(n) => element(self.0.at(n)).cast(),
            None => absent(),
        }
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let n = self.0.read("GetFocus")?.state.focus;
        if n == 0 {
            return absent();
        }
        element(self.0.at(n as usize)).cast()
    }
}

impl IInvokeProvider_Impl for Invoke_Impl {
    fn Invoke(&self) -> Result<()> {
        self.0.read("Invoke")?;
        self.0.action(1, "");
        Ok(())
    }
}
impl IValueProvider_Impl for Value_Impl {
    fn Value(&self) -> Result<BSTR> {
        Ok(self.0.read("Value")?.value.as_str().into())
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        self.0.read("IsReadOnly")?;
        Ok(false.into())
    }
    fn SetValue(&self, val: &PCWSTR) -> Result<()> {
        self.0.read("SetValue")?;
        self.0.action(2, &unsafe { val.to_string()? });
        Ok(())
    }
}

// Each range covers exactly one subtree.
fn span(id: Id) -> ITextRangeProvider {
    Span(id).into()
}
impl ITextProvider_Impl for Text_Impl {
    fn DocumentRange(&self) -> Result<ITextRangeProvider> {
        self.0.read("DocumentRange")?;
        Ok(span(self.0))
    }
    fn RangeFromChild(&self, child: Ref<IRawElementProviderSimple>) -> Result<ITextRangeProvider> {
        self.0.read("RangeFromChild")?;
        let id = child.ok()?.cast_object_ref::<Item>()?.0;
        if id.tab != self.0.tab || id.node <= DOC {
            return Err(E_INVALIDARG.into());
        }
        Ok(span(id))
    }
    fn RangeFromPoint(&self, point: &UiaPoint) -> Result<ITextRangeProvider> {
        let p = self.0.read("RangeFromPoint")?;
        Ok(span(self.0.at(hit(&p, point.x, point.y).unwrap_or(DOC))))
    }
    fn SupportedTextSelection(&self) -> Result<SupportedTextSelection> {
        self.0.read("SupportedTextSelection")?;
        Ok(SupportedTextSelection_None)
    }
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        self.0.read("GetSelection")?;
        Ok(std::ptr::null_mut())
    }
    fn GetVisibleRanges(&self) -> Result<*mut SAFEARRAY> {
        self.0.read("GetVisibleRanges")?;
        objects(&[span(self.0)])
    }
}

macro_rules! unsupported {
    ($($name:ident($($arg:ty),*) -> $ty:ty;)*) => {$(
        fn $name(&self, $(_: $arg),*) -> Result<$ty> {
            self.0.read(concat!("range.",stringify!($name)))?;
            Err(E_NOTIMPL.into())
        }
    )*};
}

impl ITextRangeProvider_Impl for Span_Impl {
    fn Clone(&self) -> Result<ITextRangeProvider> {
        self.0.read("range.Clone")?;
        Ok(span(self.0))
    }
    fn Compare(&self, other: Ref<ITextRangeProvider>) -> Result<BOOL> {
        self.0.read("range.Compare")?;
        let id = other.ok()?.cast_object_ref::<Span>()?.0;
        Ok((self.0.tab == id.tab && self.0.node == id.node).into())
    }
    fn GetEnclosingElement(&self) -> Result<IRawElementProviderSimple> {
        self.0.read("range.GetEnclosingElement")?;
        Ok(element(self.0))
    }
    fn GetText(&self, max: i32) -> Result<BSTR> {
        let p = self.0.read("range.GetText")?;
        let text = match self.0.node {
            DOC => format!("{}\n{}\n{}", NAMES[HEADING], NAMES[PARAGRAPH], p.value),
            FIELD => p.value,
            n => NAMES[n].to_owned(),
        };
        Ok(text.chars().take(max as usize).collect::<String>().as_str().into())
    }
    fn GetChildren(&self) -> Result<*mut SAFEARRAY> {
        self.0.read("range.GetChildren")?;
        let items: Vec<_> = CHILDREN[self.0.node].iter().map(|&n| element(self.0.at(n))).collect();
        objects(&items)
    }
    unsupported! {
        CompareEndpoints(TextPatternRangeEndpoint, Ref<ITextRangeProvider>, TextPatternRangeEndpoint) -> i32;
        ExpandToEnclosingUnit(TextUnit) -> ();
        FindAttribute(UIA_TEXTATTRIBUTE_ID, &VARIANT, BOOL) -> ITextRangeProvider;
        FindText(&BSTR, BOOL, BOOL) -> ITextRangeProvider;
        GetAttributeValue(UIA_TEXTATTRIBUTE_ID) -> VARIANT;
        GetBoundingRectangles() -> *mut SAFEARRAY;
        Move(TextUnit, i32) -> i32;
        MoveEndpointByUnit(TextPatternRangeEndpoint, TextUnit, i32) -> i32;
        MoveEndpointByRange(TextPatternRangeEndpoint, Ref<ITextRangeProvider>, TextPatternRangeEndpoint) -> ();
        Select() -> ();
        AddToSelection() -> ();
        RemoveFromSelection() -> ();
        ScrollIntoView(BOOL) -> ();
    }
}
