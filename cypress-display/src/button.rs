// Required Notice: Copyright (c) 2026 Omair Kamil
// See LICENSE file in root directory for license terms.

use crate::prefs::{save_brightness, save_rotation};
use rppal::gpio::Gpio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU16, Ordering};
use std::time::{Duration, Instant};
use tokio::time::sleep;

pub const DEFAULT_BUTTON_PIN: u8 = 14;

/// Starts a single-button monitor on the specified GPIO pin (defaults to GPIO 14 / Pin 8)
/// implementing the multi-gesture state machine:
/// - Single tap: Decrements brightness by 16 (min 0)
/// - Double tap: Increments brightness by 16 (max 240)
/// - Long press (>= 500ms): Cycles rotation (0 -> 90 -> 180 -> 270 -> 0)
pub fn start_single_button_monitor(
    pin_num: u8,
    brightness: Arc<AtomicU8>,
    rotation: Arc<AtomicU16>,
) {
    let gpio = match Gpio::new() {
        Ok(g) => g,
        Err(e) => {
            log::error!("Button: Failed to init GPIO: {}", e);
            return;
        }
    };

    let pin = match gpio.get(pin_num) {
        Ok(p) => p.into_input_pullup(),
        Err(e) => {
            log::error!("Button: Failed to claim GPIO {}: {}", pin_num, e);
            return;
        }
    };

    tokio::spawn(async move {
        let dec_brightness = || {
            let current = brightness.load(Ordering::Relaxed);
            let final_val = current.saturating_sub(16);
            brightness.store(final_val, Ordering::Relaxed);
            tokio::task::spawn_blocking(move || {
                save_brightness(final_val);
            });
            log::info!(
                "Button (GPIO {}): Decreased brightness to {}",
                pin_num,
                final_val
            );
        };

        let inc_brightness = || {
            let current = brightness.load(Ordering::Relaxed);
            let final_val = current.saturating_add(16).min(240);
            brightness.store(final_val, Ordering::Relaxed);
            tokio::task::spawn_blocking(move || {
                save_brightness(final_val);
            });
            log::info!(
                "Button (GPIO {}): Increased brightness to {}",
                pin_num,
                final_val
            );
        };

        let cycle_rotation = || {
            let current = rotation.load(Ordering::Relaxed);
            let new_val = match current {
                0 => 90,
                90 => 180,
                180 => 270,
                _ => 0,
            };
            rotation.store(new_val, Ordering::Relaxed);
            tokio::task::spawn_blocking(move || {
                save_rotation(new_val);
            });
            log::info!(
                "Button (GPIO {}): Rotated display to {} deg",
                pin_num,
                new_val
            );
        };

        let mut button_down = false;
        let mut down_time = Instant::now();
        let mut tap_count = 0;
        let mut last_tap_time = Instant::now();
        let mut long_press_fired = false;

        log::info!("Button monitor successfully started on GPIO {}", pin_num);

        loop {
            let current_state = pin.is_low();

            if current_state && !button_down {
                // Pressed
                button_down = true;
                down_time = Instant::now();
                long_press_fired = false;
            } else if !current_state && button_down {
                // Released
                button_down = false;
                if !long_press_fired && down_time.elapsed() < Duration::from_millis(500) {
                    tap_count += 1;
                    last_tap_time = Instant::now();
                }
            } else if current_state && button_down {
                // Held
                if !long_press_fired && down_time.elapsed() >= Duration::from_millis(500) {
                    long_press_fired = true;
                    cycle_rotation();
                    tap_count = 0;
                }
            }

            if !button_down
                && tap_count > 0
                && last_tap_time.elapsed() >= Duration::from_millis(300)
            {
                if tap_count == 1 {
                    dec_brightness();
                } else if tap_count >= 2 {
                    inc_brightness();
                }
                tap_count = 0;
            }

            sleep(Duration::from_millis(20)).await;
        }
    });
}
