//! Platform-specific process handling.

/// Make sure the MCP server (and anything it spawns) dies with us.
///
/// On Windows, children are not killed when their parent exits. We put
/// *this* process in a Job Object with `KILL_ON_JOB_CLOSE`; children inherit
/// the job, and the job's only handle closes when we exit. Assigning
/// ourselves before spawning avoids the race of assigning the child after it
/// may already have started grandchildren (`npx` → `node`).
///
/// On Unix the server sees EOF on stdin when we exit, which MCP servers treat
/// as shutdown, and `kill_on_drop` covers the normal exit path.
pub fn tie_children_to_this_process() {
    #[cfg(windows)]
    windows_job::assign_self();
}

#[cfg(windows)]
mod windows_job {
    use std::mem::{size_of, zeroed};
    use std::ptr::null;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    pub fn assign_self() {
        // SAFETY: plain Win32 calls with valid arguments. The job handle is
        // intentionally never closed: it must live exactly as long as this
        // process, and the OS closes it on exit.
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                return;
            }
            // Fails harmlessly if we are in a job that forbids nesting.
            let _ = AssignProcessToJobObject(job, GetCurrentProcess());
        }
    }
}
