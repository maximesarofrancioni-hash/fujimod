//! X-Processor 5 service sessions: confirm stock service mode and arm nothing.
//!
//! The reset guard must already be set by the stock service entry; it is read,
//! never written. The debug read gate is borrowed only while stock code and
//! service state are read, then restored to its original value. After an
//! unknown completion no further command is sent.
use super::{GuardArmed, Result, ServiceModeError, check_product};
use crate::{Limits, access::range};
use fujimod_catalog_workflows::{WorkflowError, Xp5ServiceSetup};
use fujimod_usb::ff80::commands::configuration::ConfigurationView;
use fujimod_usb::{
    ff80::{Session, SessionState, commands::info::InfoSelector},
    operations::{checks, configuration, memory::read_range},
};
use std::num::NonZeroU32;

/// Confirm the connected camera is the selected one in stock service mode with
/// its reset guard set. `progress` receives one line per step as it runs.
pub async fn prepare_service_session(
    session: &mut Session,
    setup: &Xp5ServiceSetup,
    limits: Limits,
    progress: &mut (dyn FnMut(&str) + Send),
) -> Result<GuardArmed> {
    let mut limits = limits;
    limits.memory.read = NonZeroU32::new(limits.memory.read.get().min(setup.memory_read_bytes))
        .ok_or(WorkflowError::Range)?;
    progress("Checking the camera");
    check_product(session, &setup.identity).await?;
    let version = session
        .device_info(InfoSelector::InternalVersion)
        .await?
        .text;
    if !setup
        .identity
        .internal_versions
        .iter()
        .any(|expected| expected.trim() == version.trim())
    {
        return Err(ServiceModeError::OtherVersion(version));
    }
    let guard = byte(session, setup.guard.offset, limits).await?;
    if guard != setup.guard.value {
        return Err(ServiceModeError::GuardNotSet(guard));
    }
    let gate = byte(session, setup.debug_offset, limits).await?;
    if gate > 1 {
        return Err(ServiceModeError::Unexpected {
            name: "debug flag".into(),
            value: gate.into(),
        });
    }
    let outcome = confirm(session, setup, limits, gate, progress).await;
    if session.state() == SessionState::Ready {
        let cleanup = async {
            if byte(session, setup.debug_offset, limits).await? != gate {
                configuration::write_byte_verified(
                    session,
                    ConfigurationView::Ram,
                    setup.debug_offset,
                    gate,
                    limits.configuration,
                )
                .await?;
            }
            Ok::<_, ServiceModeError>(())
        }
        .await;
        if cleanup.is_err() {
            session.invalidate_completion();
        }
        outcome?;
        cleanup?;
    } else {
        outcome?;
    }
    progress("Service session prepared");
    Ok(GuardArmed {
        guard_was_set: true,
        debug_flag_before: gate,
    })
}

async fn confirm(
    session: &mut Session,
    setup: &Xp5ServiceSetup,
    limits: Limits,
    gate: u8,
    progress: &mut (dyn FnMut(&str) + Send),
) -> Result<()> {
    if gate == 0 {
        configuration::write_byte_verified(
            session,
            ConfigurationView::Ram,
            setup.debug_offset,
            1,
            limits.configuration,
        )
        .await?;
    }
    progress("Verifying stock camera code");
    for check in &setup.code_checks {
        if !checks::region_matches(
            session,
            range(check.range.address, check.range.size)?,
            limits.memory,
            check.sha256.bytes(),
        )
        .await?
        {
            return Err(ServiceModeError::CodeDiffers(check.name.clone()));
        }
    }
    progress("Confirming service mode");
    let mode = u32::from_le_bytes(
        read(session, setup.system_mode.address, 4, limits)
            .await?
            .try_into()
            .expect("four bytes"),
    );
    if mode != setup.system_mode.value {
        return Err(ServiceModeError::Unexpected {
            name: "system mode".into(),
            value: mode,
        });
    }
    let callback = u64::from_le_bytes(
        read(session, setup.callback_slot, 8, limits)
            .await?
            .try_into()
            .expect("eight bytes"),
    );
    if callback != 0 {
        return Err(ServiceModeError::CallbackSlotInUse(callback));
    }
    if read(session, setup.configuration_pointer, 8, limits).await? == [0; 8] {
        return Err(ServiceModeError::Unexpected {
            name: "configuration pointer".into(),
            value: 0,
        });
    }
    let guard = byte(session, setup.guard.offset, limits).await?;
    if guard != setup.guard.value {
        return Err(ServiceModeError::GuardNotSet(guard));
    }
    Ok(())
}

async fn byte(session: &mut Session, offset: u32, limits: Limits) -> Result<u8> {
    Ok(configuration::read_byte(
        session,
        ConfigurationView::Ram,
        offset,
        limits.configuration,
    )
    .await?)
}

async fn read(session: &mut Session, address: u32, size: u32, limits: Limits) -> Result<Vec<u8>> {
    Ok(read_range(session, range(address, size)?, limits.memory).await?)
}

#[cfg(test)]
mod tests;
