// Required Notice: Copyright (c) 2026 Omair Kamil
// See LICENSE file in root directory for license terms.
//
use cypress_display::cedar_client::CedarClient;
use cypress_display::cedar_client::{ResponseStatus, ServerMode, ServerState};
use cypress_display::display::TargetDisplay;
use cypress_display::renderer::draw_ui;
use cypress_display::renderer::{DrawState, RotatedDisplay, Rotation};
use cypress_display::ssd1306::Ssd1306_128_64;
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*};
use rppal::i2c::I2c;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU16, Ordering};
use std::time::Duration;
use tokio::time::sleep;

pub async fn run_display_if_present() {
    // Wait for IMU probing in the main server thread to finish to prevent I2C bus collisions
    let mut i = 0;
    while !crate::IMU_PROBING_COMPLETE.load(Ordering::Acquire) {
        if i >= 200 {
            // 10 seconds (200 * 50ms)
            log::warn!(
                "Timed out waiting for IMU probing to complete; proceeding with display init"
            );
            break;
        }
        sleep(Duration::from_millis(50)).await;
        i += 1;
    }
    // Settling delay after IMU probing finishes
    sleep(Duration::from_millis(100)).await;

    let addr = {
        let mut i2c = match I2c::new() {
            Ok(i) => i,
            Err(e) => {
                log::error!("Failed to initialize I2C for display probe: {}", e);
                return;
            }
        };

        let mut found_addr = 0x3C;
        if i2c.set_slave_address(0x3C).is_err() || i2c.write(&[]).is_err() {
            if i2c.set_slave_address(0x3D).is_err() || i2c.write(&[]).is_err() {
                log::info!("No display found at 0x3C or 0x3D");
                return;
            }
            found_addr = 0x3D;
        }
        found_addr
    };

    log::info!("Found display at address 0x{:X}", addr);

    // Load preferences
    let initial_brightness = cypress_display::prefs::load_brightness();
    let initial_brightness = (initial_brightness.min(240) / 16) * 16;
    let initial_rotation = cypress_display::prefs::load_rotation();

    let shared_brightness = Arc::new(AtomicU8::new(initial_brightness));
    let shared_rotation = Arc::new(AtomicU16::new(initial_rotation));

    cypress_display::button::start_single_button_monitor(
        cypress_display::button::DEFAULT_BUTTON_PIN,
        shared_brightness.clone(),
        shared_rotation.clone(),
    );

    log::info!("Initializing SSD1306 (128x64)");

    // Outer retry loop for resilience
    loop {
        match Ssd1306_128_64::new(addr) {
            Ok(raw) => {
                let current_rot = Rotation::from_degrees(shared_rotation.load(Ordering::Relaxed));
                let disp = RotatedDisplay::new_binary_128_64(raw, current_rot);
                if let Err(e) =
                    run_display_loop(disp, shared_brightness.clone(), shared_rotation.clone()).await
                {
                    log::error!("Display loop terminated with error: {:?}", e);
                }
            }
            Err(e) => log::error!("Failed to initialize SSD1306 (128x64): {:?}", e),
        }

        log::info!("Attempting to restart display task in 5 seconds...");
        sleep(Duration::from_secs(5)).await;
    }
}

async fn run_display_loop<D>(
    mut disp: RotatedDisplay<D, BinaryColor>,
    shared_brightness: Arc<AtomicU8>,
    shared_rotation: Arc<AtomicU16>,
) -> Result<(), Box<dyn std::error::Error>>
where
    D: TargetDisplay + DrawTarget<Color = BinaryColor> + OriginDimensions,
    D::Error: std::fmt::Debug,
{
    if let Err(e) = disp.parent.turn_on().await {
        log::error!("Failed to turn on display: {:?}", e);
        return Err(e);
    }
    let mut current_brightness = shared_brightness.load(Ordering::Relaxed);
    if let Err(e) = disp.parent.set_brightness(current_brightness).await {
        log::warn!("Failed to set initial brightness: {:?}", e);
    }
    let mut current_rotation = Rotation::from_degrees(shared_rotation.load(Ordering::Relaxed));

    let mut client = CedarClient::new();
    let mut last_slew: Option<ServerState> = None;
    let mut stale_angle = 0;

    let mut interval = tokio::time::interval(Duration::from_millis(100));

    loop {
        interval.tick().await;

        let target_brightness = shared_brightness.load(Ordering::Relaxed);
        if target_brightness != current_brightness {
            if let Err(e) = disp.parent.set_brightness(target_brightness).await {
                log::warn!("Failed to set display brightness: {:?}", e);
            } else {
                current_brightness = target_brightness;
            }
        }

        let target_rotation_deg = shared_rotation.load(Ordering::Relaxed);
        let target_rotation = Rotation::from_degrees(target_rotation_deg);
        if target_rotation != current_rotation {
            disp.set_rotation(target_rotation);
            current_rotation = target_rotation;
        }

        if current_brightness == 0 {
            // Display is off; skip pulling state and drawing
            continue;
        }

        let resp = client.get_state().await;
        let draw_state = if resp.status != ResponseStatus::Success {
            DrawState::Message(format!("{:?}", resp.status))
        } else if let Some(state) = &resp.server_state {
            match state.server_mode {
                ServerMode::Operating => {
                    if !state.has_slew_request {
                        if state.has_solution {
                            last_slew = None;
                        }
                        if let Some(slew) = &last_slew {
                            let state = DrawState::Operating(slew, Some(stale_angle));
                            stale_angle = (stale_angle + 9) % 360;
                            state
                        } else {
                            DrawState::Message("No Target".to_string())
                        }
                    } else {
                        last_slew = Some(state.clone());
                        DrawState::Operating(state, None)
                    }
                }
                ServerMode::Calibrating => DrawState::Message("Calibrating".to_string()),
                _ => DrawState::Message("Setup Mode".to_string()),
            }
        } else {
            DrawState::Message("...".to_string())
        };

        disp.clear();
        draw_ui(&mut disp, &draw_state);
        if let Err(e) = disp.parent.flush().await {
            log::warn!("Failed to flush to display: {:?}", e);
            return Err(e); // Abort loop so outer loop re-initializes
        }
    }
}
