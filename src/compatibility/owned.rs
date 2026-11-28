//! Disposable processes enter a kill-on-close job atomically at creation.
use anyhow::{Result, ensure};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::Command,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
            STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

pub(super) struct Child {
    process: OwnedHandle,
    job: Option<OwnedHandle>,
    pid: u32,
}
impl Child {
    pub fn spawn(command: &Command) -> Result<Self> {
        let raw_job = unsafe { CreateJobObjectW(null(), null()) };
        ensure!(
            !raw_job.is_null(),
            "Cannot create disposable process job: {}",
            std::io::Error::last_os_error()
        );
        let job = unsafe { OwnedHandle::from_raw_handle(raw_job) };
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        ensure!(
            unsafe {
                SetInformationJobObject(
                    raw_job,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&limits) as u32,
                )
            } != 0,
            "Cannot configure disposable process job: {}",
            std::io::Error::last_os_error()
        );
        let mut size = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        }
        ensure!(
            size > 0 && size <= 65536,
            "Invalid process attribute buffer size"
        );
        // usize storage provides the alignment required by the opaque list.
        let mut storage = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        ensure!(
            unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } != 0,
            "Cannot initialize process attributes"
        );
        struct Attributes(windows_sys::Win32::System::Threading::LPPROC_THREAD_ATTRIBUTE_LIST);
        impl Drop for Attributes {
            fn drop(&mut self) {
                unsafe {
                    DeleteProcThreadAttributeList(self.0);
                }
            }
        }
        let _attributes = Attributes(list);
        ensure!(
            unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    (&raw_job as *const windows_sys::Win32::Foundation::HANDLE).cast(),
                    std::mem::size_of_val(&raw_job),
                    null_mut(),
                    null(),
                )
            } != 0,
            "Cannot assign disposable job at process creation: {}",
            std::io::Error::last_os_error()
        );
        let application: Vec<u16> = command.get_program().encode_wide().chain(Some(0)).collect();
        let mut arguments = crate::launch::quote(command.get_program());
        for arg in command.get_args() {
            arguments.push(b' ' as u16);
            arguments.extend(crate::launch::quote(arg));
        }
        ensure!(!arguments.contains(&0), "Process argument contains NUL");
        arguments.push(0);
        // Windows environment names are case-insensitive. Inherited secrets
        // stay in process memory and are never included in proof artifacts.
        let mut env: BTreeMap<OsString, OsString> = std::env::vars_os()
            .map(|(key, value)| (OsString::from(key.to_string_lossy().to_uppercase()), value))
            .collect();
        for (key, value) in command.get_envs() {
            let key = OsString::from(key.to_string_lossy().to_uppercase());
            if let Some(value) = value {
                env.insert(key, value.into());
            } else {
                env.remove(&key);
            }
        }
        let mut environment = Vec::new();
        for (key, value) in env {
            environment.extend(key.encode_wide());
            environment.push(b'=' as u16);
            environment.extend(value.encode_wide());
            environment.push(0);
        }
        environment.push(0);
        let directory = command.get_current_dir().map(|d| {
            d.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        });
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = list;
        let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        ensure!(
            unsafe {
                CreateProcessW(
                    application.as_ptr(),
                    arguments.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                    environment.as_ptr().cast(),
                    directory.as_ref().map_or(null(), |d| d.as_ptr()),
                    &startup.StartupInfo,
                    &mut process,
                )
            } != 0,
            "Cannot launch owned disposable process: {}",
            std::io::Error::last_os_error()
        );
        unsafe {
            CloseHandle(process.hThread);
        }
        Ok(Self {
            process: unsafe { OwnedHandle::from_raw_handle(process.hProcess) },
            job: Some(job),
            pid: process.dwProcessId,
        })
    }
    pub fn id(&self) -> u32 {
        self.pid
    }
    #[cfg(test)]
    pub fn terminate_process_only(&self) -> Result<()> {
        ensure!(
            unsafe {
                windows_sys::Win32::System::Threading::TerminateProcess(
                    self.process.as_raw_handle(),
                    1,
                )
            } != 0,
            "Cannot terminate test process"
        );
        ensure!(
            unsafe { WaitForSingleObject(self.process.as_raw_handle(), 5000) } == WAIT_OBJECT_0,
            "Test process did not exit"
        );
        Ok(())
    }
    pub fn try_wait(&self) -> Result<Option<u32>> {
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                ensure!(
                    unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } != 0,
                    "Cannot read disposable process status"
                );
                Ok(Some(code))
            }
            _ => Err(std::io::Error::last_os_error().into()),
        }
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        drop(self.job.take());
        // Closing the job also kills descendants if Vojo exits without unwinding.
        unsafe {
            WaitForSingleObject(self.process.as_raw_handle(), 5000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dropping_owned_job_terminates_only_its_child() {
        let mut command = Command::new(
            std::env::var_os("ComSpec").unwrap_or_else(|| "C:\\Windows\\System32\\cmd.exe".into()),
        );
        command.args(["/d", "/c", "ping -n 30 127.0.0.1 >nul"]);
        let child = Child::spawn(&command).unwrap();
        let handle = child.process.try_clone().unwrap();
        assert!(child.try_wait().unwrap().is_none());
        drop(child);
        assert_eq!(
            unsafe { WaitForSingleObject(handle.as_raw_handle(), 5000) },
            WAIT_OBJECT_0
        );
    }
}
