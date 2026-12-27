fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn zstr(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&x| x == 0).unwrap_or(b.len())])
}
use std::{
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Devices::{DeviceAndDriverInstallation::*, HumanInterfaceDevice::*},
    Foundation::*,
    Storage::FileSystem::*,
    System::{IO::*, Threading::*},
};
pub fn paths() -> Vec<String> {
    unsafe {
        let mut guid = zeroed();
        HidD_GetHidGuid(&mut guid);
        let list = SetupDiGetClassDevsW(&guid, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        let mut out = Vec::new();
        if list == -1 {
            return out;
        }
        let mut b = [0u64; 1024];
        let detail = b.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        for i in 0..1024 {
            let mut d: SP_DEVICE_INTERFACE_DATA = zeroed();
            d.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(list, null(), &guid, i, &mut d) == 0 {
                break;
            }
            if SetupDiGetDeviceInterfaceDetailW(list, &d, detail, 8192, null_mut(), null_mut()) != 0 {
                let name = std::slice::from_raw_parts(b.as_ptr().cast::<u16>().add(2), 4094);
                out.push(zstr(name).to_ascii_lowercase())
            }
        }
        SetupDiDestroyDeviceInfoList(list);
        out
    }
}
pub struct Hid {
    pub file: HANDLE,
    pub pre: isize,
    pub caps: HIDP_CAPS,
    pub ids: (u16, u16),
    event: HANDLE,
}
impl Drop for Hid {
    fn drop(&mut self) {
        unsafe {
            if self.pre != 0 {
                HidD_FreePreparsedData(self.pre);
            }
            if !self.event.is_null() {
                CloseHandle(self.event);
            }
            CloseHandle(self.file);
        }
    }
}
impl Hid {
    pub fn open(path: &str) -> Option<Self> {
        Self::open_access(path, GENERIC_READ).ok()
    }
    pub fn output(path: &str) -> Result<Self, u32> {
        Self::open_access(path, GENERIC_READ | GENERIC_WRITE)
    }
    fn open_access(path: &str, access: u32) -> Result<Self, u32> {
        unsafe {
            let file = CreateFileW(
                wide(path).as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            if file == INVALID_HANDLE_VALUE {
                return Err(GetLastError());
            }
            let mut d = Self { file, pre: 0, caps: zeroed(), ids: (0, 0), event: null_mut() };
            let mut id: HIDD_ATTRIBUTES = zeroed();
            id.Size = size_of::<HIDD_ATTRIBUTES>() as _;
            if !HidD_GetAttributes(file, &mut id)
                || !HidD_GetPreparsedData(file, &mut d.pre)
            {
                return Err(GetLastError());
            }
            let status = HidP_GetCaps(d.pre, &mut d.caps);
            if status != 0x110000 {
                return Err(status as u32);
            }
            d.ids = (id.VendorID, id.ProductID);
            {
                d.event = CreateEventW(null(), 1, 0, null());
                if d.event.is_null() {
                    return Err(GetLastError());
                }
            }
            Ok(d)
        }
    }
    // One in-flight operation on this handle. Always finish cancellation before releasing either stack buffer.
    fn transfer(&self, buf: &mut [u8], ms: u32, write: bool) -> Result<usize, u32> {
        unsafe {
            let mut o: OVERLAPPED = zeroed();
            o.hEvent = self.event;
            let mut n = 0;
            let ok = if write {
                WriteFile(self.file, buf.as_ptr(), buf.len() as _, &mut n, &mut o)
            } else {
                ReadFile(self.file, buf.as_mut_ptr(), buf.len() as _, &mut n, &mut o)
            };
            if ok == 0 {
                let code = GetLastError();
                if code != ERROR_IO_PENDING {
                    return Err(code);
                }
            }
            if GetOverlappedResultEx(self.file, &o, &mut n, ms, 0) == 0 {
                let code = GetLastError();
                CancelIoEx(self.file, &o);
                GetOverlappedResult(self.file, &o, &mut n, 1);
                return Err(code);
            }
            Ok(n as usize)
        }
    }
    pub fn write(&mut self, buf: &mut [u8]) -> Result<usize, u32> {
        self.transfer(buf, 100, true)
    }
    pub fn read(&self, buf: &mut [u8], ms: u32) -> Option<usize> {
        self.transfer(buf, ms, false).ok().filter(|n| *n > 0 && *n <= buf.len())
    }
}
