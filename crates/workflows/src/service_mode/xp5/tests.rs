use super::*;
use crate::bulk::tests::{info, limits, opened, read};
use crate::service_mode::tests::byte;
use fujimod_catalog_firmware_identity::FirmwareIdentity;
use fujimod_catalog_workflows::{Preparation, WorkflowDefinition};
use fujimod_usb::testing::Exchange;
use futures_lite::future::block_on;

const GUARD: u32 = 163;
const GATE: u32 = 247;
const CODE: u32 = 12288;
const MODE: u32 = 8208;
const SLOT: u32 = 8216;
const POINTER: u32 = 8192;
const STOCK: [u8; 64] = [0x5a; 64];

fn setup() -> Xp5ServiceSetup {
    let json = r#"{
        "$schema":"https://fujimod.com/schemas/service-workflow.generated.schema.json","schema":1,
        "firmware_id":"sample-1","firmware_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "identity":{"products":["X-E5"],"internal_versions":["1.63"],"code_checks":[]},
        "xp5_setup":{"memory_read_bytes":256,"configuration_bytes":4096,"configuration_pointer":8192,
            "debug_offset":247,"guard":{"offset":163,"value":1},"system_mode":{"address":8208,"value":7},
            "callback_slot":8216,"code_checks":[{"name":"reader","address":12288,"size":64,
            "sha256":"cc7321cce5e4409bd8077d58422e1214969059bbd40b4eeb0de0a642f40f7282"}]},
        "persistence":null
    }"#;
    let definition = WorkflowDefinition::from_json(
        json,
        &FirmwareIdentity::new("sample-1", &"a".repeat(64)).unwrap(),
    )
    .unwrap();
    let Preparation::Xp5(setup) = definition.preparation().unwrap() else {
        panic!("XP5 setup expected");
    };
    setup.clone()
}

/// The camera's answers after identification and the guard read.
struct Camera {
    gate: u8,
    code: [u8; 64],
    mode: u32,
    slot: [u8; 8],
}
const STOCK_CAMERA: Camera = Camera {
    gate: 0,
    code: STOCK,
    mode: 7,
    slot: [0; 8],
};

fn identified(version: &str) -> Vec<Exchange> {
    let mut s = info(4, "X-E5");
    s.extend(info(8, version));
    s
}
fn steps(camera: &Camera) -> Vec<Exchange> {
    let mut s = identified("1.63");
    s.extend(byte(GUARD, 1, false));
    s.extend(byte(GATE, camera.gate, false));
    if camera.gate == 0 {
        s.extend(byte(GATE, 1, true));
        s.extend(byte(GATE, 1, false));
    }
    s.extend(read(CODE, &camera.code));
    let stock = camera.code == STOCK;
    if stock {
        s.extend(read(MODE, &camera.mode.to_le_bytes()));
    }
    let mode = stock && camera.mode == 7;
    if mode {
        s.extend(read(SLOT, &camera.slot));
    }
    if mode && camera.slot == [0; 8] {
        s.extend(read(POINTER, &0x1234_5000u64.to_le_bytes()));
        s.extend(byte(GUARD, 1, false));
    }
    s.extend(byte(GATE, 1, false));
    if camera.gate == 0 {
        s.extend(byte(GATE, 0, true));
        s.extend(byte(GATE, 0, false));
    }
    s
}
fn prepare(steps: Vec<Exchange>) -> (Result<GuardArmed>, usize) {
    let (mut session, script) = opened(steps);
    let result = block_on(prepare_service_session(
        &mut session,
        &setup(),
        limits(),
        &mut |_| {},
    ));
    (result, script.remaining())
}

#[test]
fn prepared_session_restores_the_borrowed_gate_and_never_writes_the_guard() {
    for gate in [0, 1] {
        let (result, remaining) = prepare(steps(&Camera {
            gate,
            ..STOCK_CAMERA
        }));
        let armed = result.unwrap();
        assert!(armed.guard_was_set);
        assert_eq!(armed.debug_flag_before, gate);
        assert_eq!(remaining, 0);
    }
}

#[test]
fn unset_guard_refuses_before_any_write() {
    let mut s = identified("1.63");
    s.extend(byte(GUARD, 0, false));
    let (result, remaining) = prepare(s);
    assert!(matches!(result, Err(ServiceModeError::GuardNotSet(0))));
    assert_eq!(remaining, 0);
}

#[test]
fn other_internal_version_refuses_before_configuration_access() {
    let (result, remaining) = prepare(identified("1.62"));
    assert!(matches!(result, Err(ServiceModeError::OtherVersion(version)) if version == "1.62"));
    assert_eq!(remaining, 0);
}

#[test]
fn refusals_after_borrowing_restore_the_gate() {
    let cases = [
        Camera {
            code: [0; 64],
            ..STOCK_CAMERA
        },
        Camera {
            mode: 6,
            ..STOCK_CAMERA
        },
        Camera {
            slot: [1, 0, 0, 0, 0, 0, 0, 0],
            ..STOCK_CAMERA
        },
    ];
    for camera in &cases {
        let (result, remaining) = prepare(steps(camera));
        match result {
            Err(ServiceModeError::CodeDiffers(name)) => assert_eq!(name, "reader"),
            Err(ServiceModeError::Unexpected { name, value }) => {
                assert_eq!((name.as_str(), value), ("system mode", 6))
            }
            Err(ServiceModeError::CallbackSlotInUse(slot)) => assert_eq!(slot, 1),
            other => panic!("unexpected outcome {other:?}"),
        }
        assert_eq!(remaining, 0);
    }
}
