// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A minimal WMI client over COM (`legacy/src/support/Wmi.{h,cpp}`): connect to a namespace, query,
//! read and write properties, call methods.
//!
//! The C++ caller kept a `ComScope` alive around its WMI use (`core/System.cpp`: `ROOT\CIMV2`,
//! `Win32_OptionalFeature.InstallState`). Here [`Service::connect`] enters the MTA itself, and the
//! service and every object it returns hold that apartment, so COM cannot be uninitialized while
//! an interface is still alive. They are not `Send`, as the COM pointers they wrap.
#![allow(unsafe_code)]

use crate::com::ComApartment;
use crate::error::{Error, Result};
use crate::wide::to_wide_z;
use std::mem::ManuallyDrop;
use std::rc::Rc;
use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
};
use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I2, VT_I4, VT_I8, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UNKNOWN,
    VariantClear,
};
use windows::Win32::System::Wmi::{
    IEnumWbemClassObject, IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE, WbemLocator,
};
use windows_core::{BSTR, IUnknown, Interface, PCWSTR};

/// A VARIANT cleared on drop.
struct Variant(VARIANT);

impl Variant {
    fn new() -> Self {
        Self(VARIANT::default())
    }

    fn vt(&self) -> VARENUM {
        // SAFETY: every VARIANT starts with its type tag; a default one is VT_EMPTY.
        unsafe { self.0.Anonymous.Anonymous.vt }
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        // SAFETY: the VARIANT is valid (empty or filled by a COM call or by us); VariantClear
        // frees what it owns and leaves it empty.
        let _ = unsafe { VariantClear(&raw mut self.0) };
    }
}

/// The indexes `lower..=upper` of a one-dimensional SAFEARRAY (as a half-open range).
fn bounds(array: *const SAFEARRAY) -> std::ops::Range<i64> {
    if array.is_null() {
        return 0..0;
    }
    // SAFETY: a valid SAFEARRAY owned by a live VARIANT (caller); dimension 1.
    let lower = unsafe { SafeArrayGetLBound(array, 1) }.unwrap_or(0);
    // SAFETY: as above.
    let upper = unsafe { SafeArrayGetUBound(array, 1) }.unwrap_or(-1);
    i64::from(lower)..i64::from(upper) + 1
}

/// `wcstoull(text, &end, 10)` with "nothing parsed" as `None`: leading white space, an optional
/// sign (a minus negates, modulo 2^64), decimal digits; overflow gives `u64::MAX`.
fn parse_u64(text: &str) -> Option<u64> {
    let text = text.trim_start();
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let count = digits.bytes().take_while(u8::is_ascii_digit).count();
    if count == 0 {
        return None;
    }
    let value = digits[..count].parse::<u64>().unwrap_or(u64::MAX);
    Some(if negative && value != u64::MAX {
        value.wrapping_neg()
    } else {
        value
    })
}

/// The text of a BSTR (null: empty).
fn text_of(text: &BSTR) -> String {
    String::from_utf16_lossy(text)
}

/// Text for a WQL string literal: backslashes and both quotes escaped (`Wmi::Quote`).
#[must_use]
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if matches!(c, '\\' | '"' | '\'') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Sets the call security of one interface proxy, as `Wmi.cpp` `Blanket` does.
///
/// Every interface of a COM object has its own proxy, so the blanket must be set on the very
/// interface that makes the calls (`IWbemServices`, `IEnumWbemClassObject`), passed by upcast and
/// never through `cast::<IUnknown>()`: that `QueryInterface` returns the identity `IUnknown`, a
/// different proxy, and WMI then answers `WBEM_E_ACCESS_DENIED` (0x80041003).
fn blanket(proxy: impl windows_core::Param<IUnknown>) {
    // SAFETY: a live proxy; the same blanket as the C++ (NTLM/Kerberos negotiate by WinNT, call
    // level, impersonate). A failure is ignored there too.
    let _ = unsafe {
        CoSetProxyBlanket(
            proxy,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
    };
}

/// A WMI object: an instance, a class, method parameters.
#[derive(Debug, Clone)]
pub struct Object {
    // Declared before the apartment: released first.
    obj: IWbemClassObject,
    com: Rc<ComApartment>,
}

impl Object {
    fn get(&self, name: &str) -> Option<Variant> {
        let wide = to_wide_z(name);
        let mut var = Variant::new();
        // SAFETY: a NUL-terminated name and a VARIANT to fill; type and flavor not asked for.
        unsafe { self.obj.Get(PCWSTR(wide.as_ptr()), 0, &raw mut var.0, None, None) }.ok()?;
        Some(var)
    }

    /// An integer property of up to 32 bits (`VT_I4`, `VT_UI4`, `VT_I2`, `VT_UI2`, `VT_UI1`).
    #[must_use]
    pub fn get_u32(&self, name: &str) -> Option<u32> {
        let var = self.get(name)?;
        // SAFETY: the union member read is the one the type tag names.
        unsafe {
            let value = &var.0.Anonymous.Anonymous.Anonymous;
            match var.vt() {
                VT_I4 => Some(value.lVal as u32),
                VT_UI4 => Some(value.ulVal),
                VT_I2 => Some(u32::from(value.iVal as u16)),
                VT_UI2 => Some(u32::from(value.uiVal)),
                VT_UI1 => Some(u32::from(value.bVal)),
                _ => None,
            }
        }
    }

    /// A 64-bit property: WMI hands `uint64` over as a decimal string; `VT_UI8` / `VT_I8` and the
    /// narrow types of [`Object::get_u32`] are accepted too.
    #[must_use]
    pub fn get_u64(&self, name: &str) -> Option<u64> {
        let var = self.get(name)?;
        // SAFETY: the union member read is the one the type tag names.
        unsafe {
            let value = &var.0.Anonymous.Anonymous.Anonymous;
            match var.vt() {
                VT_BSTR if !value.bstrVal.is_empty() => return parse_u64(&text_of(&value.bstrVal)),
                VT_BSTR => return None, // a null BSTR: the C++ fell through to the narrow types
                VT_UI8 => return Some(value.ullVal),
                VT_I8 => return Some(value.llVal as u64),
                _ => {}
            }
        }
        self.get_u32(name).map(u64::from)
    }

    /// A boolean property.
    #[must_use]
    pub fn get_bool(&self, name: &str) -> Option<bool> {
        let var = self.get(name)?;
        if var.vt() != VT_BOOL {
            return None;
        }
        // SAFETY: a VT_BOOL holds `boolVal`.
        Some(unsafe { var.0.Anonymous.Anonymous.Anonymous.boolVal } != VARIANT_FALSE)
    }

    /// A string property; empty when missing, null or not a string.
    #[must_use]
    pub fn get_string(&self, name: &str) -> String {
        let Some(var) = self.get(name) else {
            return String::new();
        };
        if var.vt() != VT_BSTR {
            return String::new();
        }
        // SAFETY: a VT_BSTR holds `bstrVal` (possibly null: empty).
        text_of(unsafe { &var.0.Anonymous.Anonymous.Anonymous.bstrVal })
    }

    /// A string array property; empty when missing or of another type. Null elements are skipped.
    #[must_use]
    pub fn get_strings(&self, name: &str) -> Vec<String> {
        let Some(var) = self.get(name) else {
            return Vec::new();
        };
        if var.vt() != VARENUM(VT_ARRAY.0 | VT_BSTR.0) {
            return Vec::new();
        }
        // SAFETY: a VT_ARRAY | VT_BSTR holds `parray`.
        let array = unsafe { var.0.Anonymous.Anonymous.Anonymous.parray };
        let mut out = Vec::new();
        for i in bounds(array).filter_map(|i| i32::try_from(i).ok()) {
            let mut element = BSTR::new();
            // SAFETY: a BSTR array; SafeArrayGetElement writes a copy that `element` frees.
            if unsafe { SafeArrayGetElement(array, &raw const i, (&raw mut element).cast()) }.is_ok()
                && !element.is_empty()
            {
                out.push(text_of(&element));
            }
        }
        out
    }

    /// An embedded object property.
    #[must_use]
    pub fn get_embedded(&self, name: &str) -> Option<Self> {
        let var = self.get(name)?;
        if var.vt() != VT_UNKNOWN {
            return None;
        }
        // SAFETY: a VT_UNKNOWN holds `punkVal` (possibly None), owned by `var`.
        let unknown: &Option<IUnknown> = unsafe { &var.0.Anonymous.Anonymous.Anonymous.punkVal };
        let obj = unknown.as_ref()?.cast::<IWbemClassObject>().ok()?;
        Some(self.wrap(obj))
    }

    /// An array of embedded objects; elements that are not WMI objects are skipped.
    #[must_use]
    pub fn get_embedded_array(&self, name: &str) -> Vec<Self> {
        let Some(var) = self.get(name) else {
            return Vec::new();
        };
        if var.vt() != VARENUM(VT_ARRAY.0 | VT_UNKNOWN.0) {
            return Vec::new();
        }
        // SAFETY: a VT_ARRAY | VT_UNKNOWN holds `parray`.
        let array = unsafe { var.0.Anonymous.Anonymous.Anonymous.parray };
        let mut out = Vec::new();
        for i in bounds(array).filter_map(|i| i32::try_from(i).ok()) {
            let mut element: Option<IUnknown> = None;
            // SAFETY: an IUnknown array; SafeArrayGetElement writes an AddRef'ed pointer that
            // `element` releases.
            if unsafe { SafeArrayGetElement(array, &raw const i, (&raw mut element).cast()) }.is_ok()
                && let Some(obj) = element.and_then(|e| e.cast::<IWbemClassObject>().ok())
            {
                out.push(self.wrap(obj));
            }
        }
        out
    }

    fn wrap(&self, obj: IWbemClassObject) -> Self {
        Self {
            obj,
            com: Rc::clone(&self.com),
        }
    }

    fn put(&self, name: &str, var: &Variant) -> Result<()> {
        let wide = to_wide_z(name);
        // SAFETY: a NUL-terminated name and a valid VARIANT; type 0: the property's own.
        unsafe { self.obj.Put(PCWSTR(wide.as_ptr()), 0, &raw const var.0, 0) }
            .map_err(|e| Error::from_windows(name, &e))
    }

    /// Sets a 32-bit integer (as `VT_I4`, which WMI takes for `uint32`).
    pub fn put_u32(&self, name: &str, value: u32) -> Result<()> {
        let mut var = Variant::new();
        // SAFETY: tag and member written together on an empty VARIANT.
        unsafe {
            let inner = &mut *var.0.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = value as i32;
        }
        self.put(name, &var)
    }

    /// Sets a 64-bit integer (CIM `uint64` travels as a decimal string).
    pub fn put_u64(&self, name: &str, value: u64) -> Result<()> {
        self.put_string(name, &value.to_string())
    }

    /// Sets a boolean.
    pub fn put_bool(&self, name: &str, value: bool) -> Result<()> {
        let mut var = Variant::new();
        // SAFETY: tag and member written together on an empty VARIANT.
        unsafe {
            let inner = &mut *var.0.Anonymous.Anonymous;
            inner.vt = VT_BOOL;
            inner.Anonymous.boolVal = if value { VARIANT_TRUE } else { VARIANT_FALSE };
        }
        self.put(name, &var)
    }

    /// Sets a string.
    pub fn put_string(&self, name: &str, value: &str) -> Result<()> {
        let mut var = Variant::new();
        // SAFETY: tag and member written together on an empty VARIANT; the BSTR is freed by
        // VariantClear when `var` drops.
        unsafe {
            let inner = &mut *var.0.Anonymous.Anonymous;
            inner.vt = VT_BSTR;
            inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(value));
        }
        self.put(name, &var)
    }

    /// The `ReturnValue` of a method's out-parameters; a missing one counts as 0 (success).
    #[must_use]
    pub fn return_value(&self) -> u32 {
        self.get_u32("ReturnValue").unwrap_or(0)
    }

    /// The COM object, for calls this wrapper does not cover.
    #[must_use]
    pub fn as_raw(&self) -> &IWbemClassObject {
        &self.obj
    }
}

/// `ReturnValue` of a method call's out-parameters (`Wmi::ReturnValue`): 0 when there are none.
#[must_use]
pub fn return_value(out: Option<&Object>) -> u32 {
    out.map_or(0, Object::return_value)
}

/// A connection to a WMI namespace.
#[derive(Debug, Clone)]
pub struct Service {
    // Declared before the apartment: released first.
    svc: IWbemServices,
    com: Rc<ComApartment>,
}

impl Service {
    /// Connects to a namespace, e.g. `ROOT\CIMV2` or `ROOT\Microsoft\Windows\Storage`, entering
    /// the MTA for this thread (a thread already in an STA keeps it).
    pub fn connect(namespace: &str) -> Result<Self> {
        let com = Rc::new(ComApartment::mta());
        // SAFETY: COM is usable on this thread (the apartment above); in-process server.
        let locator: IWbemLocator = unsafe { CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| Error::from_windows("CoCreateInstance(WbemLocator)", &e))?;
        let none = BSTR::new();
        // SAFETY: a live locator; null user, password, locale and authority (the current user).
        let svc = unsafe {
            locator.ConnectServer(
                &BSTR::from(namespace),
                &none,
                &none,
                &none,
                0,
                &none,
                None::<&IWbemContext>,
            )
        }
        .map_err(|e| Error::from_windows(format!("WMI {namespace}"), &e))?;
        blanket(&svc);
        Ok(Self { svc, com })
    }

    fn wrap(&self, obj: IWbemClassObject) -> Object {
        Object {
            obj,
            com: Rc::clone(&self.com),
        }
    }

    /// Runs a WQL query and collects every object (forward-only, semisynchronous).
    pub fn query(&self, wql: &str) -> Result<Vec<Object>> {
        // SAFETY: a live service; no context.
        let items: IEnumWbemClassObject = unsafe {
            self.svc.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(wql),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None::<&IWbemContext>,
            )
        }
        .map_err(|e| Error::from_windows(wql, &e))?;
        blanket(&items);
        let mut out = Vec::new();
        loop {
            let mut slot = [None];
            let mut returned: u32 = 0;
            // SAFETY: a live enumerator; one slot and its count.
            let hr = unsafe { items.Next(WBEM_INFINITE, &mut slot, &raw mut returned) };
            // Difference from `Wmi.cpp` `Query`, which ended on any HRESULT other than S_OK: a
            // failure (a semisynchronous query reports a bad WQL, an access denial or an unknown
            // class here, not in ExecQuery) is now an error instead of an empty result.
            // WBEM_S_FALSE (1) and an empty batch still mean the end of the results.
            if hr.is_err() {
                return Err(Error::hresult(wql, hr.0));
            }
            if hr.0 != 0 || returned == 0 {
                break;
            }
            let [object] = slot;
            if let Some(object) = object {
                out.push(self.wrap(object));
            }
        }
        Ok(out)
    }

    /// The empty in-parameters of `class.method`, to fill with `put_*`; `None` when it takes none.
    pub fn in_params(&self, class: &str, method: &str) -> Result<Option<Object>> {
        let mut cls: Option<IWbemClassObject> = None;
        // SAFETY: a live service; `cls` receives the class; no context or call result.
        unsafe {
            self.svc.GetObject(
                &BSTR::from(class),
                WBEM_GENERIC_FLAG_TYPE(0),
                None::<&IWbemContext>,
                Some(&raw mut cls),
                None,
            )
        }
        .map_err(|e| Error::from_windows(class, &e))?;
        let cls = cls.ok_or_else(|| Error::hresult(class, windows::Win32::Foundation::E_POINTER.0))?;
        let wide = to_wide_z(method);
        let mut definition: Option<IWbemClassObject> = None;
        // SAFETY: a NUL-terminated method name; the out-signature is not asked for.
        unsafe { cls.GetMethod(PCWSTR(wide.as_ptr()), 0, &raw mut definition, std::ptr::null_mut()) }
            .map_err(|e| Error::from_windows(format!("{class}.{method}"), &e))?;
        let Some(definition) = definition else {
            return Ok(None);
        };
        // SAFETY: a live class object.
        let instance = unsafe { definition.SpawnInstance(0) }.map_err(|e| Error::from_windows(method, &e))?;
        Ok(Some(self.wrap(instance)))
    }

    /// Calls `method` on an object path (an instance's `__PATH` / `__RELPATH`, or a class name for
    /// static methods). HRESULT failures become errors; `ReturnValue` is left to the caller.
    pub fn call(&self, object_path: &str, method: &str, input: Option<&Object>) -> Result<Option<Object>> {
        let mut out: Option<IWbemClassObject> = None;
        // SAFETY: a live service; `out` receives the out-parameters; no context or call result.
        unsafe {
            self.svc.ExecMethod(
                &BSTR::from(object_path),
                &BSTR::from(method),
                WBEM_GENERIC_FLAG_TYPE(0),
                None::<&IWbemContext>,
                input.map(|i| &i.obj),
                Some(&raw mut out),
                None,
            )
        }
        .map_err(|e| Error::from_windows(method, &e))?;
        Ok(out.map(|o| self.wrap(o)))
    }

    /// The COM service, for calls this wrapper does not cover.
    #[must_use]
    pub fn as_raw(&self) -> &IWbemServices {
        &self.svc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote("VirtualMachinePlatform"), "VirtualMachinePlatform");
        assert_eq!(quote(r#"a\b"c'd"#), r#"a\\b\"c\'d"#);
    }

    #[test]
    fn u64_strings() {
        assert_eq!(parse_u64("123"), Some(123));
        assert_eq!(parse_u64("  42abc"), Some(42));
        assert_eq!(parse_u64("+7"), Some(7));
        assert_eq!(parse_u64("-1"), Some(u64::MAX));
        assert_eq!(parse_u64("99999999999999999999999"), Some(u64::MAX));
        assert_eq!(parse_u64("x1"), None);
        assert_eq!(parse_u64(""), None);
    }

    #[test]
    fn operating_system_has_a_caption() {
        let svc = Service::connect(r"ROOT\CIMV2").unwrap();
        let rows = svc
            .query("SELECT Caption, OSType, TotalVisibleMemorySize, Primary, MUILanguages FROM Win32_OperatingSystem")
            .unwrap();
        assert_eq!(rows.len(), 1);
        let os = &rows[0];
        let caption = os.get_string("Caption");
        assert!(caption.contains("Windows"), "{caption}");
        assert_eq!(os.get_u32("OSType"), Some(18)); // WINNT
        assert!(os.get_u64("TotalVisibleMemorySize").is_some_and(|kb| kb > 0));
        assert_eq!(os.get_bool("Primary"), Some(true));
        assert!(!os.get_strings("MUILanguages").is_empty());
        assert_eq!(os.get_string("NoSuchProperty"), "");
        assert_eq!(os.get_u32("Caption"), None);
    }

    #[test]
    fn bad_query_is_an_error() {
        let svc = Service::connect(r"ROOT\CIMV2").unwrap();
        let err = svc.query("SELECT * FROM No_Such_Class_Here").unwrap_err();
        assert_eq!(err.code(), 0x8004_1010); // WBEM_E_INVALID_CLASS
        assert!(
            err.to_string().starts_with("SELECT * FROM No_Such_Class_Here: "),
            "{err}"
        );
        assert!(Service::connect(r"ROOT\NoSuchNamespace").is_err());
    }

    #[test]
    fn static_method_with_parameters() {
        // StdRegProv.GetStringValue(HKLM, CurrentVersion, ProductName): in-params, Put*, ExecMethod
        // and ReturnValue.
        let svc = Service::connect(r"ROOT\DEFAULT").unwrap();
        let input = svc.in_params("StdRegProv", "GetStringValue").unwrap().unwrap();
        input.put_u32("hDefKey", 0x8000_0002).unwrap();
        input
            .put_string("sSubKeyName", r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
            .unwrap();
        input.put_string("sValueName", "ProductName").unwrap();
        let out = svc.call("StdRegProv", "GetStringValue", Some(&input)).unwrap();
        assert_eq!(return_value(out.as_ref()), 0);
        assert!(out.unwrap().get_string("sValue").contains("Windows"));
        assert_eq!(return_value(None), 0);
    }
}
