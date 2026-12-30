//! `templates` toolset — Reference circuit library for validated subcircuit templates.
//!
//! Templates are JSON files stored in `~/.copperpour/templates/` (user) and
//! shipped as embedded defaults. Claude retrieves a template and adapts it to the
//! user's project — this prevents hallucinating component values.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{ToolContext, ToolDef, get_path, invalid_arg, require_str};
use copperpour_sexp::schematic::{find_lib_symbol, symbol_bounds_for_instance, symbol_instance};
use copperpour_sexp::text_bounds::symbol_field_extent;
use serde_json::json;
use std::path::PathBuf;
use tracing::{debug, info, warn};

// ─── Embedded starter templates ──────────────────────────────────────────────

fn builtin_templates() -> Vec<serde_json::Value> {
    vec![
        json!({
            "id": "usb_c_5v_sink",
            "name": "USB-C Power Sink (5V default)",
            "description": "USB Type-C receptacle with CC resistors for 5V default power and ESD protection on D+/D-.",
            "category": "connectivity/usb",
            "tags": ["usb-c", "power", "5v", "sink"],
            "components": [
                {"ref_prefix": "J", "lib_id": "Connector:USB_C_Receptacle_USB2.0_16P", "value": "USB_C", "footprint": "Connector_USB:USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal", "notes": "USB-C receptacle, 16-pin USB 2.0"},
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "5.1k", "quantity": 2, "footprint": "Resistor_SMD:R_0402_1005Metric", "package": "0402", "notes": "CC1 and CC2 pull-down — required for 5V default current"},
                {"ref_prefix": "D", "lib_id": "Power_Protection:PRTR5V0U2X", "value": "PRTR5V0U2X", "quantity": 1, "footprint": "Package_TO_SOT_SMD:SOT-143", "notes": "ESD protection on D+/D-"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "100nF", "quantity": 1, "footprint": "Capacitor_SMD:C_0402_1005Metric", "package": "0402", "notes": "VBUS decoupling"}
            ],
            "connections": [
                {"from": "J.VBUS", "to_net": "VUSB", "notes": "5V power from USB host"},
                {"from": "J.CC1", "via": "R1", "to_net": "GND", "notes": "5.1k pull-down identifies as UFP sink"},
                {"from": "J.CC2", "via": "R2", "to_net": "GND", "notes": "5.1k pull-down"},
                {"from": "J.D+", "to_net": "USB_DP", "notes": "USB data positive"},
                {"from": "J.D-", "to_net": "USB_DN", "notes": "USB data negative"},
                {"from": "J.GND", "to_net": "GND", "notes": "Ground"},
                {"from": "D.I/O1", "to_net": "USB_DP", "notes": "ESD clamp on D+"},
                {"from": "D.I/O2", "to_net": "USB_DN", "notes": "ESD clamp on D-"},
                {"from": "D.VCC", "to_net": "VUSB"},
                {"from": "D.GND", "to_net": "GND"},
                {"from": "C1.1", "to_net": "VUSB", "notes": "VBUS decoupling at the connector"},
                {"from": "C1.2", "to_net": "GND"}
            ],
            "pwr_flags": ["VUSB", "GND"],
            "no_connects": ["J.SH", "J.A8", "J.B8"],
            "design_notes": "CC resistor value is critical: 5.1k ±1% for default 5V/900mA. For USB 2.0 only, connect D+/D- directly to MCU. For USB 3.x, route TX/RX as controlled impedance pairs.",
            "references": ["USB Type-C Spec Rev 2.0, Table 4-25"]
        }),
        json!({
            "id": "ldo_3v3",
            "name": "3.3V LDO Regulator",
            "description": "Low-dropout 3.3V regulator with input/output capacitors. Generic topology, adapt MPN to your needs.",
            "category": "power/regulator",
            "tags": ["ldo", "3v3", "regulator", "power"],
            "components": [
                {"ref_prefix": "U", "lib_id": "Regulator_Linear:AP2112K-3.3", "value": "AP2112K-3.3", "footprint": "Package_TO_SOT_SMD:SOT-23-5", "notes": "3.3V 600mA LDO, stable with 1uF ceramic capacitors"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "1uF", "quantity": 1, "footprint": "Capacitor_SMD:C_0402_1005Metric", "package": "0402", "notes": "C1: input capacitor — ceramic X5R or X7R"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "1uF", "quantity": 1, "footprint": "Capacitor_SMD:C_0402_1005Metric", "package": "0402", "notes": "C2: output capacitor — ceramic X5R or X7R"}
            ],
            "connections": [
                {"from": "U.VIN", "to_net": "VIN", "notes": "Input voltage, 6V max (6.5V absolute)"},
                {"from": "U.EN", "to_net": "VIN", "notes": "EN has an internal 3M pull-down: left open, the regulator stays off"},
                {"from": "U.VOUT", "to_net": "VCC_3V3", "notes": "3.3V regulated output"},
                {"from": "U.GND", "to_net": "GND", "notes": "Ground — ensure low-impedance path"},
                {"from": "C1.1", "to_net": "VIN", "notes": "Input capacitor at the VIN pin"},
                {"from": "C1.2", "to_net": "GND"},
                {"from": "C2.1", "to_net": "VCC_3V3", "notes": "Output capacitor at the VOUT pin"},
                {"from": "C2.2", "to_net": "GND"}
            ],
            "pwr_flags": ["VIN", "GND"],
            "no_connects": ["U.4"],
            "design_notes": "C1 and C2 in the connections are the first and second capacitor in the component list; apply_template numbers them from the schematic's next free reference. AP2112K-3.3 is stable with 1uF ceramic capacitors on input and output; place both within 5mm of the pins. Dropout is 250mV typical / 400mV max at 600mA, so a 5V rail keeps regulating down to USB's 4.4V minimum. Pin 4 is NC. The absolute maximum input is 6.5V: on a hot-plugged USB VBUS input, cable inductance rings with small input capacitance and can overshoot that — clamp it with a TVS or choose a regulator rated for a higher input (e.g. LP38693, 10V). AMS1117-class LDOs are a poor default here: ~1.1V dropout, and they need an output capacitor with controlled ESR (tantalum) rather than ceramic.",
            "references": ["Diodes AP2112 datasheet DS39724 Rev. 2-2"]
        }),
        json!({
            "id": "stm32_minimal",
            "name": "STM32 Minimal System",
            "description": "STM32 MCU with HSE crystal, decoupling caps, reset circuit, boot-mode pull-downs and SWD debug header.",
            "category": "mcu/stm32",
            "tags": ["stm32", "mcu", "minimal", "crystal", "swd"],
            "components": [
                {"ref_prefix": "U", "lib_id": "MCU_ST_STM32F4:STM32F411CEUx", "value": "STM32F411CEU6", "footprint": "Package_DFN_QFN:QFN-48-1EP_7x7mm_P0.5mm_EP5.6x5.6mm", "notes": "48-pin UFQFPN"},
                {"ref_prefix": "Y", "lib_id": "Device:Crystal", "value": "8MHz", "quantity": 1, "footprint": "Crystal:Crystal_SMD_5032-2Pin_5.0x3.2mm", "notes": "HSE crystal — STM32F411 accepts 4-26MHz"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "20pF", "quantity": 2, "footprint": "Capacitor_SMD:C_0402_1005Metric", "package": "0402", "notes": "C1, C2: crystal load caps — calculate from the crystal's CL"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "100nF", "quantity": 4, "footprint": "Capacitor_SMD:C_0402_1005Metric", "package": "0402", "notes": "C3-C5: one per VDD pin (3); C6: VDDA"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "4.7uF", "quantity": 1, "footprint": "Capacitor_SMD:C_0603_1608Metric", "package": "0603", "notes": "C7: bulk decoupling on VDD"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "4.7uF", "quantity": 1, "footprint": "Capacitor_SMD:C_0603_1608Metric", "package": "0603", "notes": "C8: VCAP1 — internal regulator, ESR < 1 ohm"},
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "10k", "quantity": 1, "footprint": "Resistor_SMD:R_0402_1005Metric", "package": "0402", "notes": "R1: NRST pull-up"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "100nF", "quantity": 1, "footprint": "Capacitor_SMD:C_0402_1005Metric", "package": "0402", "notes": "C9: NRST filter cap to GND"},
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "10k", "quantity": 2, "footprint": "Resistor_SMD:R_0402_1005Metric", "package": "0402", "notes": "R2: BOOT0 pull-down; R3: PB2 (BOOT1) pull-down"},
                {"ref_prefix": "J", "lib_id": "Connector:Conn_ARM_JTAG_SWD_10", "value": "SWD", "footprint": "Connector_PinHeader_1.27mm:PinHeader_2x05_P1.27mm_Vertical", "notes": "10-pin Cortex debug header"}
            ],
            "connections": [
                {"from": "U.VDD", "to_net": "VCC_3V3", "notes": "All three VDD pins to 3.3V"},
                {"from": "U.VDDA", "to_net": "VCC_3V3", "notes": "Analog supply — add ferrite bead for sensitive analog work"},
                {"from": "U.VBAT", "to_net": "VCC_3V3", "notes": "No backup battery: tie VBAT to VDD"},
                {"from": "U.VSS", "to_net": "GND", "notes": "All VSS pins to ground"},
                {"from": "U.VSSA", "to_net": "GND", "notes": "Analog ground"},
                {"from": "U.VCAP1", "to_net": "VCAP1", "notes": "Internal regulator output — only C8 on this net"},
                {"from": "C8.1", "to_net": "VCAP1"},
                {"from": "C8.2", "to_net": "GND"},
                {"from": "U.NRST", "to_net": "NRST", "notes": "Reset with 10k pull-up + 100nF cap"},
                {"from": "R1.1", "to_net": "NRST"},
                {"from": "R1.2", "to_net": "VCC_3V3"},
                {"from": "C9.1", "to_net": "NRST"},
                {"from": "C9.2", "to_net": "GND"},
                {"from": "U.BOOT0", "to_net": "BOOT0", "notes": "Low: boot from flash. Pull high to enter the system bootloader"},
                {"from": "R2.1", "to_net": "BOOT0"},
                {"from": "R2.2", "to_net": "GND"},
                {"from": "U.PB2", "to_net": "BOOT1", "notes": "PB2 is BOOT1: it must be low for the system bootloader"},
                {"from": "R3.1", "to_net": "BOOT1"},
                {"from": "R3.2", "to_net": "GND"},
                {"from": "U.PH0", "to_net": "HSE_IN", "notes": "PH0 = RCC_OSC_IN, crystal input"},
                {"from": "Y.1", "to_net": "HSE_IN"},
                {"from": "C1.1", "to_net": "HSE_IN"},
                {"from": "C1.2", "to_net": "GND"},
                {"from": "U.PH1", "to_net": "HSE_OUT", "notes": "PH1 = RCC_OSC_OUT, crystal output"},
                {"from": "Y.2", "to_net": "HSE_OUT"},
                {"from": "C2.1", "to_net": "HSE_OUT"},
                {"from": "C2.2", "to_net": "GND"},
                {"from": "C3.1", "to_net": "VCC_3V3", "notes": "C3-C5 each at one VDD pin"},
                {"from": "C3.2", "to_net": "GND"},
                {"from": "C4.1", "to_net": "VCC_3V3"},
                {"from": "C4.2", "to_net": "GND"},
                {"from": "C5.1", "to_net": "VCC_3V3"},
                {"from": "C5.2", "to_net": "GND"},
                {"from": "C6.1", "to_net": "VCC_3V3", "notes": "At the VDDA pin"},
                {"from": "C6.2", "to_net": "GND"},
                {"from": "C7.1", "to_net": "VCC_3V3"},
                {"from": "C7.2", "to_net": "GND"},
                {"from": "U.PA13", "to_net": "SWDIO", "notes": "PA13 = SYS_JTMS-SWDIO"},
                {"from": "J.SWDIO/TMS", "to_net": "SWDIO"},
                {"from": "U.PA14", "to_net": "SWCLK", "notes": "PA14 = SYS_JTCK-SWCLK"},
                {"from": "J.SWCLK/TCK", "to_net": "SWCLK"},
                {"from": "J.~{RESET}", "to_net": "NRST", "notes": "Lets the debugger reset the MCU"},
                {"from": "J.VTref", "to_net": "VCC_3V3", "notes": "Target voltage reference for the probe"},
                {"from": "J.GND", "to_net": "GND"},
                {"from": "J.GNDDetect", "to_net": "GND"}
            ],
            "pwr_flags": ["VCC_3V3", "GND"],
            "no_connects": [
                "J.6", "J.7", "J.8",
                "U.2", "U.3", "U.4", "U.10", "U.11", "U.12", "U.13", "U.14", "U.15",
                "U.16", "U.17", "U.18", "U.19", "U.21", "U.25", "U.26", "U.27", "U.28",
                "U.29", "U.30", "U.31", "U.32", "U.33", "U.38", "U.39", "U.40", "U.41",
                "U.42", "U.43", "U.45", "U.46"
            ],
            "design_notes": "C1-C9 and R1-R3 in the connections count each prefix's parts in component-list order; apply_template numbers them from the schematic's next free reference. Crystal load cap formula: CL = (C1*C2)/(C1+C2) + Cstray; ST suggests 10pF as a rough estimate of pin plus board capacitance. Place all decoupling caps within 3mm of their pin. VCAP1: STM32F411 has a single VCAP pin, which needs 4.7uF with ESR < 1 ohm; parts with two VCAP pins (e.g. STM32F407) use 2.2uF on each — check your variant. SWO (PB3) can be routed to the header's SWO/TDO pin for trace output.",
            "references": ["ST DS10314: STM32F411xC/xE datasheet", "AN4488: Getting started with STM32F4 MCU hardware development"]
        }),
        json!({
            "id": "i2c_pullups",
            "name": "I2C Bus Pull-ups",
            "description": "Standard I2C pull-up resistors for SDA and SCL lines.",
            "category": "connectivity/i2c",
            "tags": ["i2c", "pull-up", "bus"],
            "components": [
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k", "quantity": 2, "footprint": "Resistor_SMD:R_0402_1005Metric", "package": "0402", "notes": "SDA and SCL pull-ups. Use 2.2k for fast-mode (400kHz), 1k for fast-mode plus (1MHz)"}
            ],
            "connections": [
                {"from": "R1.1", "to_net": "SDA", "notes": "I2C data line"},
                {"from": "R1.2", "to_net": "VCC_3V3", "notes": "Pull to I2C bus voltage"},
                {"from": "R2.1", "to_net": "SCL", "notes": "I2C clock line"},
                {"from": "R2.2", "to_net": "VCC_3V3", "notes": "Pull to I2C bus voltage"}
            ],
            "pwr_flags": ["VCC_3V3"],
            "design_notes": "One set of pull-ups per I2C bus — do NOT add pull-ups on every device. Value depends on bus speed and capacitance. 4.7k is safe for standard mode (100kHz) with <400pF bus capacitance.",
            "references": ["NXP UM10204: I2C-bus specification"]
        }),
        json!({
            "id": "led_indicator",
            "name": "LED Indicator Circuit",
            "description": "Simple LED with current-limiting resistor, driven by a GPIO pin.",
            "category": "misc/led",
            "tags": ["led", "indicator", "gpio"],
            "components": [
                {"ref_prefix": "D", "lib_id": "Device:LED", "value": "LED_Green", "quantity": 1, "footprint": "LED_SMD:LED_0603_1608Metric", "package": "0603", "notes": "Standard indicator LED"},
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "1k", "quantity": 1, "footprint": "Resistor_SMD:R_0402_1005Metric", "package": "0402", "notes": "Current limiter: R = (Vcc - Vf) / If. For 3.3V, green Vf≈2.1V, If=1.2mA → 1k"}
            ],
            "connections": [
                {"from": "GPIO", "to": "R1.1", "notes": "GPIO output drives LED through resistor"},
                {"from": "R1.2", "to": "D1.A", "notes": "Resistor to LED anode"},
                {"from": "D1.K", "to_net": "GND", "notes": "LED cathode to ground"}
            ],
            "pwr_flags": ["GND"],
            "design_notes": "R = (VCC - Vf) / If. For 3.3V GPIO: green (Vf=2.1V) → 1k gives 1.2mA. Red (Vf=1.8V) → 680R gives 2.2mA. Bright LEDs may only need 0.5mA. Check your LED's datasheet for Vf and recommended If.",
            "references": []
        }),
        json!({
            "id": "buck_converter",
            "name": "Buck Converter (Step-Down)",
            "description": "Synchronous buck converter with input/output caps, inductor, and feedback resistors. Generic topology — adapt MPN and passives to your voltage/current needs.",
            "category": "power/switching",
            "tags": ["buck", "step-down", "switching", "regulator", "power"],
            "components": [
                {"ref_prefix": "U", "lib_id": "Regulator_Switching:TPS563200", "value": "TPS563200DDCR", "footprint": "Package_TO_SOT_SMD:SOT-23-6", "notes": "3A sync buck, 4.5-17V input. Substitute: AP63356, MP2315, SY8089"},
                {"ref_prefix": "L", "lib_id": "Device:L", "value": "4.7uH", "quantity": 1, "footprint": "Inductor_SMD:L_Bourns_SRN6045TA", "notes": "Inductor — check datasheet for recommended value and saturation current > Iout*1.3"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "10uF", "quantity": 2, "footprint": "Capacitor_SMD:C_0805_2012Metric", "package": "0805", "notes": "Input capacitors — X5R/X7R ceramic, voltage rating > Vin*1.5"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "22uF", "quantity": 2, "footprint": "Capacitor_SMD:C_0805_2012Metric", "package": "0805", "notes": "Output capacitors — low ESR ceramic"},
                {"ref_prefix": "C", "lib_id": "Device:C", "value": "100nF", "quantity": 1, "footprint": "Capacitor_SMD:C_0402_1005Metric", "package": "0402", "notes": "Boot cap"},
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "100k", "quantity": 1, "footprint": "Resistor_SMD:R_0402_1005Metric", "package": "0402", "notes": "Feedback upper resistor — adjust for target Vout"},
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "49.9k", "quantity": 1, "footprint": "Resistor_SMD:R_0402_1005Metric", "package": "0402", "notes": "Feedback lower resistor — Vout = Vref * (1 + Rtop/Rbot)"}
            ],
            "connections": [
                {"from": "U.VIN", "to_net": "VIN", "notes": "Input power"},
                {"from": "U.EN", "to_net": "VIN", "notes": "EN is active high and must be pulled up to run; tied to VIN here"},
                {"from": "C1.1", "to_net": "VIN", "notes": "C1, C2: input capacitors at the VIN pin"},
                {"from": "C1.2", "to_net": "GND"},
                {"from": "C2.1", "to_net": "VIN"},
                {"from": "C2.2", "to_net": "GND"},
                {"from": "U.SW", "to": "L1.1", "notes": "Switch node to inductor"},
                {"from": "U.VBST", "to": "C5.1", "notes": "C5: bootstrap cap from VBST to SW"},
                {"from": "U.SW", "to": "C5.2"},
                {"from": "L1.2", "to_net": "VOUT", "notes": "Inductor output"},
                {"from": "C3.1", "to_net": "VOUT", "notes": "C3, C4: output capacitors"},
                {"from": "C3.2", "to_net": "GND"},
                {"from": "C4.1", "to_net": "VOUT"},
                {"from": "C4.2", "to_net": "GND"},
                {"from": "U.VFB", "via": "R1", "to_net": "VOUT", "notes": "R1: feedback upper resistor"},
                {"from": "U.VFB", "via": "R2", "to_net": "GND", "notes": "R2: feedback lower resistor"},
                {"from": "U.GND", "to_net": "GND", "notes": "Power ground — kelvin sense to output cap GND"}
            ],
            "pwr_flags": ["VIN", "VOUT", "GND"],
            "design_notes": "C1-C5 and R1-R2 in the connections count each prefix's parts in component-list order; apply_template numbers them from the schematic's next free reference. Layout is critical: keep input caps close to VIN/GND pins, keep SW trace short and wide (high di/dt), keep feedback divider close to FB pin away from SW node. Ground plane under inductor improves EMI. Calculate passives from datasheet — do NOT guess values.",
            "references": ["TI SLVA477: Application Note for TPS563200"]
        }),
    ]
}

// ─── Template storage paths ──────────────────────────────────────────────────

fn user_templates_dir() -> Option<PathBuf> {
    crate::app_dirs::user_data_dir().map(|dir| dir.join("templates"))
}

/// Load all templates: builtins + any user-created ones from disk.
async fn load_all_templates() -> Vec<serde_json::Value> {
    let mut templates = builtin_templates();

    if let Some(user_dir) = user_templates_dir().filter(|dir| dir.is_dir())
        && let Ok(mut rd) = tokio::fs::read_dir(&user_dir).await
    {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                match tokio::fs::read_to_string(&path).await {
                    Ok(content) => match serde_json::from_str::<serde_json::Value>(&content) {
                        Ok(tmpl) => {
                            debug!(target: "copperpour_core::tools::templates", path = %path.display(), "Loaded user template");
                            templates.push(tmpl);
                        }
                        Err(e) => {
                            warn!(target: "copperpour_core::tools::templates", path = %path.display(), error = %e, "Failed to parse user template")
                        }
                    },
                    Err(e) => {
                        warn!(target: "copperpour_core::tools::templates", path = %path.display(), error = %e, "Failed to read user template")
                    }
                }
            }
        }
    }

    templates
}

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![
        tool!(
            "search_templates",
            "Search the reference circuit template library. Returns matching templates for \
             common subcircuits (USB-C, LDO, buck converter, MCU minimal system, I2C pull-ups, etc.). \
             Use these instead of designing from scratch — templates have verified component values.",
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search string: 'usb-c', '3.3v regulator', 'stm32', 'i2c', 'led', 'buck converter', etc."
                    },
                    "category": {
                        "type": "string",
                        "description": "Filter by category: 'power', 'connectivity', 'mcu', 'misc' (optional)"
                    }
                },
                "required": ["query"]
            }),
            |args, ctx| async move { handle_search_templates(args, ctx).await }
        ),
        tool!(
            "get_template",
            "Get full details for a reference circuit template including all components, \
             connections, and design notes. Use the template ID from search_templates.",
            json!({
                "type": "object",
                "properties": {
                    "template_id": { "type": "string", "description": "Template ID (e.g. 'usb_c_5v_sink', 'ldo_3v3', 'stm32_minimal')" }
                },
                "required": ["template_id"]
            }),
            |args, ctx| async move { handle_get_template(args, ctx).await }
        ),
        tool!(
            "apply_template",
            "Instantiate a reference circuit template into the current schematic. Places components \
             in a column from position_x/position_y and, when the sheet's drawing area is known, \
             continues in new columns to the right before the frame's bottom or the title block; \
             a template that still cannot fit inside the frame, with room for its labels, is \
             refused as plan_blocked before anything is written. An unreadable drawing area is \
             named in drawing_area_unavailable and leaves one unbounded column. Then wires \
             resolvable connection-map entries with short labelled stubs. \
             net_mappings renames template nets. Inspect connections_made, connections_unresolved \
             and unconnected_pins; unresolved pins still need wiring or no-connect flags. \
             connections_to_wire is a deprecated copy of the map, not outstanding work. \
             A component's footprint is copied onto its placed symbol. Rails listed in the \
             template's pwr_flags get a PWR_FLAG on one connected pin, reported in \
             power_flags_placed and power_flags_unresolved. A rail whose saved net already has \
             a power_out pin, including an existing PWR_FLAG, is not written and is reported \
             with already_driven and driven_by. When wiring puts a template power-output pin on a \
             saved net that already has a PWR_FLAG, the flag is reported in redundant_power_flags \
             with its net, flag reference and driven_by so the caller can delete it. After wiring, \
             pins listed in the template's no_connects are marked no-connect and reported in \
             no_connects_placed and no_connects_unresolved. Placement and each net are separate writes; do not \
             reapply after a partial failure.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "template_id": { "type": "string", "description": "Template ID to instantiate" },
                    "position_x": { "type": "number", "description": "X position to place the subcircuit (mm)", "default": 100.0 },
                    "position_y": { "type": "number", "description": "Y position to place the subcircuit (mm)", "default": 100.0 },
                    "net_mappings": {
                        "type": "object",
                        "additionalProperties": true,
                        "description": "Map template net names to your project's net names. E.g. {\"VUSB\": \"VCC_5V\", \"GND\": \"GND\"}"
                    },
                    "ref_start": {
                        "type": "integer",
                        "description": "Starting reference number (e.g. 10 → R10, C10, U10). Auto-detected from this sheet if omitted. Refused as invalid_argument, before anything is written, when a designator it gives is already placed on any sheet of the hierarchy."
                    }
                },
                "required": ["schematic", "template_id"]
            }),
            |args, ctx| async move { handle_apply_template(args, ctx).await }
        ),
        tool!(
            "list_template_categories",
            "List all available template categories and the number of templates in each.",
            json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            |args, ctx| async move { handle_list_categories(args, ctx).await }
        ),
    ]
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_search_templates(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let query = match require_str(args, "query") {
        Ok(v) => v.to_lowercase(),
        Err(e) => return Ok(e),
    };
    let category_filter = args["category"].as_str().map(|s| s.to_lowercase());

    info!(target: "copperpour_core::tools::templates", query = %query, category = ?category_filter, "Searching templates");

    let templates = load_all_templates().await;
    let mut results = Vec::new();

    for tmpl in &templates {
        let id = tmpl["id"].as_str().unwrap_or("");
        let name = tmpl["name"].as_str().unwrap_or("");
        let desc = tmpl["description"].as_str().unwrap_or("");
        let category = tmpl["category"].as_str().unwrap_or("");
        let tags: Vec<&str> = tmpl["tags"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();

        // Category filter
        if let Some(ref cat) = category_filter
            && !category.to_lowercase().contains(cat)
        {
            continue;
        }

        // Search across name, description, tags, category
        let haystack =
            format!("{} {} {} {} {}", id, name, desc, category, tags.join(" ")).to_lowercase();

        let matches = query.split_whitespace().all(|word| haystack.contains(word));

        if matches {
            let component_count: usize =
                tmpl["components"].as_array().map(|a| a.len()).unwrap_or(0);
            results.push(json!({
                "id": id,
                "name": name,
                "description": desc,
                "category": category,
                "tags": tags,
                "component_count": component_count
            }));
        }
    }

    debug!(target: "copperpour_core::tools::templates", query = %query, results = results.len(), "Template search complete");

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "query": query,
            "count": results.len(),
            "templates": results
        }))
        .unwrap(),
    ))
}

async fn handle_get_template(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let template_id = match require_str(args, "template_id") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    info!(target: "copperpour_core::tools::templates", template_id = %template_id, "Loading template");

    let templates = load_all_templates().await;
    let tmpl = templates
        .iter()
        .find(|t| t["id"].as_str() == Some(&template_id));

    match tmpl {
        Some(t) => Ok(CallToolResult::text(serde_json::to_string(t).unwrap())),
        None => {
            warn!(target: "copperpour_core::tools::templates", template_id = %template_id, "Template not found");
            Ok(template_not_found(&template_id))
        }
    }
}

fn template_not_found(template_id: &str) -> CallToolResult {
    invalid_arg(
        "template_id",
        format!(
            "Template '{template_id}' not found. Use search_templates to find available templates."
        ),
    )
}

async fn handle_apply_template(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let template_id = match require_str(args, "template_id") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let base_x = args["position_x"].as_f64().unwrap_or(100.0);
    let base_y = args["position_y"].as_f64().unwrap_or(100.0);
    let mut net_mappings = std::collections::HashMap::new();
    if let Some(value) = args.get("net_mappings") {
        let Some(mappings) = value.as_object() else {
            return Ok(crate::tools::invalid_arg(
                "net_mappings",
                "must be an object of nonempty net names",
            ));
        };
        for (name, value) in mappings {
            let Some(net) = value.as_str().filter(|net| !net.trim().is_empty()) else {
                return Ok(crate::tools::invalid_arg(
                    "net_mappings",
                    "every destination must be a nonempty net name",
                ));
            };
            net_mappings.insert(name.clone(), net.to_string());
        }
    }

    info!(target: "copperpour_core::tools::templates",
        template_id = %template_id,
        schematic = %sch_path.display(),
        position = ?(base_x, base_y),
        net_mappings = ?net_mappings,
        "Applying template"
    );

    let templates = load_all_templates().await;
    let tmpl = match templates
        .iter()
        .find(|t| t["id"].as_str() == Some(&template_id))
    {
        Some(t) => t.clone(),
        None => {
            warn!(target: "copperpour_core::tools::templates", template_id = %template_id, "Template not found for apply");
            return Ok(template_not_found(&template_id));
        }
    };
    if let Err(refusal) = validate_template_fields(&tmpl) {
        return Ok(refusal);
    }

    // Templates are ordinary symbol placements. Load and validate the same
    // instance context used by the single and batch placement tools rather
    // than hand-writing a second, incomplete interpretation of KiCad's
    // instance metadata (#609).
    let (_before_source, before_tree, mut sch) =
        match copperpour_tools_schematic::tools::load_schematic_or_refusal(&sch_path)? {
            Ok(loaded) => loaded,
            Err(refusal) => return Ok(refusal),
        };
    let context = match crate::tools::sheet_instance_context(&sch_path, &mut sch) {
        Ok(context) => context,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &sch, &context) {
        return Ok(error.into_tool_result());
    }
    let source = match crate::tools::library::KiCadSymbolSource::for_file(&sch_path) {
        Ok(source) => source,
        Err(error) => return Ok(error.into_tool_result()),
    };

    // Determine starting reference numbers by scanning existing components
    let ref_start = args["ref_start"]
        .as_u64()
        .map(|n| n as usize)
        .unwrap_or_else(|| find_next_ref_number(&sch.to_source()));

    let existing_nets: std::collections::HashSet<String> =
        copperpour_sexp::schematic::extract_all_net_labels(&before_tree)
            .into_iter()
            .map(|label| label.net)
            .collect();

    let components = tmpl["components"].as_array().cloned().unwrap_or_default();
    let mut in_use = crate::tools::sch_annotate::DesignatorsInUse::new(
        &sch_path,
        &context,
        "apply_template",
        "ref_start",
    );
    let mut placed = Vec::new();
    let mut placed_targets = Vec::new();
    let mut ref_counters: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    // Place each part at the base first, to learn its extent around its origin.
    let mut extents = Vec::new();
    let mut origin = (base_x, base_y);
    let mut candidate = None;
    for comp in components.iter() {
        let ref_prefix = comp["ref_prefix"].as_str().unwrap_or("U");
        let lib_id = comp["lib_id"].as_str().unwrap_or("Device:R");
        let value = comp["value"].as_str().unwrap_or("");
        let footprint = comp["footprint"].as_str();
        let quantity = comp["quantity"].as_u64().unwrap_or(1) as usize;
        let notes = comp["notes"].as_str().unwrap_or("");

        for _q in 0..quantity {
            let counter = ref_counters
                .entry(ref_prefix.to_string())
                .or_insert(ref_start);
            let reference = format!("{}{}", ref_prefix, counter);
            *counter += 1;

            let placement = match crate::tools::sch_components::place_one_component(
                &mut sch,
                &context,
                lib_id,
                base_x,
                base_y,
                None,
                None,
                Some(&reference),
                Some(value),
                footprint,
                1,
                &source,
                crate::tools::sch_components::ComponentPlacementExtras::default(),
                &mut in_use,
                "apply_template",
            ) {
                Ok(placement) => placement,
                Err(error) => return Ok(error),
            };
            let tree = copperpour_sexp::parse_sexp(&sch.to_source())?;
            let libraries = tree
                .find("lib_symbols")
                .map(|node| node.find_all("symbol"))
                .unwrap_or_default();
            let bounds = tree
                .find_all("symbol")
                .into_iter()
                .find(|node| node.find_str("uuid") == Some(placement.uuid.as_str()))
                .and_then(|node| {
                    let instance = symbol_instance(node)?;
                    let lib = find_lib_symbol(&libraries, &instance);
                    let body = lib.and_then(|symbol| symbol_bounds_for_instance(symbol, &instance));
                    let fields = node
                        .find_all("property")
                        .into_iter()
                        .filter_map(|property| {
                            symbol_field_extent(property, &instance, lib)
                                .ok()
                                .flatten()
                                .map(|extent| extent.bounds)
                        });
                    body.into_iter().chain(fields).reduce(|mut bounds, next| {
                        bounds.include(next.min_x, next.min_y);
                        bounds.include(next.max_x, next.max_y);
                        bounds
                    })
                });
            let (x, y) = sch
                .symbols
                .iter()
                .find(|symbol| symbol.uuid == placement.uuid)
                .expect("just placed symbol")
                .position();
            extents.push(bounds.map_or((0.0, 0.0, 0.0, 0.0), |b| {
                (b.min_x - x, b.min_y - y, b.max_x - x, b.max_y - y)
            }));
            candidate = Some(tree);
            origin = (x, y);
            placed_targets.push((placement.uuid, reference.clone()));
            let mut placed_entry = json!({
                "reference": reference,
                "lib_id": lib_id,
                "value": value,
                "x": x, "y": y,
                "notes": notes
            });
            if let Some(fp) = footprint {
                placed_entry["footprint"] = json!(fp);
            }
            placed.push(placed_entry);

            debug!(target: "copperpour_core::tools::templates", reference = %reference, lib_id = %lib_id, value = %value, "Placed template component");
        }
    }

    // Then spread them over the sheet's drawing area (#89). Nothing is
    // written yet, so a template that cannot fit is refused intact.
    let area = crate::tools::schematic_drawing_area(&sch_path, &before_tree);
    let room = candidate.as_ref().map_or(LABEL_ROOM, |tree| {
        let plan = plan_template_connections(tree, &tmpl, &net_mappings, ref_start);
        label_room(plan.nets.keys().map(String::as_str))
    });
    let spots = match template_layout(&extents, origin, area.ok(), room) {
        Ok(spots) => spots,
        Err((index, edge)) => {
            let part = &placed[index];
            let advice = if matches!(edge, "left edge" | "top edge") {
                "Move the template away from that edge"
            } else {
                "Move the template away from that edge, use a larger page, or apply it on a \
                 sheet of its own"
            };
            let message = format!(
                "apply_template wrote nothing: placed from ({}, {}), the template's {} parts \
                 and their wiring labels do not fit inside the sheet's drawing frame clear of \
                 its title block; {} ({}) would come too close to the frame's {edge}. \
                 {advice}.",
                origin.0,
                origin.1,
                placed.len(),
                part["reference"].as_str().unwrap_or_default(),
                part["lib_id"].as_str().unwrap_or_default(),
            );
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "apply_template".into(),
                    reasons: vec![message.clone()],
                },
                message,
            ));
        }
    };
    for ((uuid, _), (x, y)) in placed_targets.iter().zip(spots) {
        sch.symbols
            .iter_mut()
            .find(|symbol| symbol.uuid == *uuid)
            .expect("just placed symbol")
            .translate(x - origin.0, y - origin.1);
    }

    // The editor's overwrite is an atomic compare-and-swap against the exact
    // revision loaded above. All placements are prepared in memory, so a
    // preflight or library failure leaves the schematic byte-for-byte intact.
    if let Err(error) = sch.overwrite() {
        if let Some(refusal) = crate::tools::unwritten_schematic_refusal("apply_template", &error) {
            return Ok(refusal);
        }
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            "apply_template",
            format!("schematic persistence failed: {error}"),
        ));
    }
    let committed = match copperpour_schematic_editor::Schematic::load(&sch_path) {
        Ok(schematic) => schematic,
        Err(error) => {
            return Ok(crate::tools::mutation_outcome_uncertain(
                &sch_path,
                "apply_template",
                format!("saved schematic could not be reloaded: {error}"),
            ));
        }
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &committed, &context)
    {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            "apply_template",
            format!("saved template instance validation failed: {error}"),
        ));
    }
    for ((uuid, reference), placed) in placed_targets.iter().zip(&mut placed) {
        let Some(symbol) = committed
            .symbols
            .iter()
            .find(|symbol| symbol.uuid == *uuid && symbol.reference() == Some(reference))
        else {
            return Ok(crate::tools::mutation_outcome_uncertain(
                &sch_path,
                "apply_template",
                format!("saved template readback did not contain {reference} with UUID {uuid}"),
            ));
        };
        let (x, y) = symbol.position();
        placed["x"] = json!(x);
        placed["y"] = json!(y);
    }

    info!(target: "copperpour_core::tools::templates",
        template_id = %template_id,
        components_placed = placed.len(),
        "Template applied successfully"
    );

    // Wire what the connection map describes (#89): each pin it names gets
    // a stub and a label for its net, drawn as connect_to_net draws one.
    let wiring = match wire_template_connections(
        &sch_path,
        &tmpl,
        &net_mappings,
        ref_start,
        &existing_nets,
        ctx,
    )
    .await
    {
        Ok(wiring) => wiring,
        Err(error) => {
            // Preserve placed identities so recovery never duplicates the template.
            let references = template_references(&tmpl, ref_start);
            return Ok(crate::tools::mutation_outcome_uncertain(
                &sch_path,
                "apply_template",
                format!(
                    "the parts were placed ({}), with template references placed as {}, but \
                         wiring them failed: {error:#}. Do not apply the template again; finish the \
                         remaining nets with batch_connect_to_net on the placed references.",
                    serde_json::to_string(&placed).unwrap_or_default(),
                    serde_json::to_string(&references).unwrap_or_default()
                ),
            ));
        }
    };
    let (power_flags_placed, mut power_flags_unresolved) =
        match place_template_power_flags(&sch_path, &tmpl, &net_mappings, &wiring, ctx).await {
            Ok(result) => result,
            Err(result) => {
                let not_attempted: Vec<&str> = tmpl["no_connects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| entry.as_str())
                    .collect();
                let context = uncertain_marker_context(
                    &template_id,
                    &placed,
                    &wiring,
                    None,
                    None,
                    &not_attempted,
                    area.as_ref().err().copied(),
                );
                return Ok(merge_uncertain_fields(result, context));
            }
        };
    let redundant_flags = match redundant_power_flags(&sch_path, &tmpl, ref_start) {
        Ok(flags) => flags,
        Err(reason) => {
            power_flags_unresolved.push(json!({
                "reason": format!(
                    "could not check saved nets for redundant PWR_FLAGs: {reason}"
                )
            }));
            Vec::new()
        }
    };
    let (no_connects_placed, no_connects_unresolved) =
        match place_template_no_connects(&sch_path, &tmpl, ref_start, &wiring, ctx).await {
            Ok(result) => result,
            Err(result) => {
                let context = uncertain_marker_context(
                    &template_id,
                    &placed,
                    &wiring,
                    Some((&power_flags_placed, &power_flags_unresolved)),
                    Some(&redundant_flags),
                    &[],
                    area.as_ref().err().copied(),
                );
                return Ok(merge_uncertain_fields(result, context));
            }
        };
    let mut unconnected_pins = wiring.unconnected.clone();
    unconnected_pins.retain(|pin| !no_connects_placed.contains(pin));
    // Retain the released guide field while callers migrate to observed results.
    let connections = tmpl["connections"].as_array().cloned().unwrap_or_default();
    let mapped_connections: Vec<serde_json::Value> = connections
        .iter()
        .map(|conn| {
            let mut c = conn.clone();
            let original_net = c["to_net"].as_str().map(String::from);
            if let Some(net) = original_net
                && let Some(mapped) = net_mappings.get(&net)
            {
                c["to_net"] = json!(mapped);
                c["mapped_from"] = json!(net);
            }
            c
        })
        .collect();

    let mut response = json!({
        "template": template_id,
        "components_placed": placed,
        "connections_to_wire": mapped_connections,
        "connections_made": wiring.made,
        "connections_unresolved": wiring.unresolved,
        "unconnected_pins": unconnected_pins,
        "joined_existing_nets": wiring.joined_existing,
        "power_flags_placed": power_flags_placed,
        "power_flags_unresolved": power_flags_unresolved,
        "redundant_power_flags": redundant_flags,
        "no_connects_placed": no_connects_placed,
        "no_connects_unresolved": no_connects_unresolved,
        "design_notes": tmpl["design_notes"],
        "next_steps": "The reported connections were wired. Inspect unresolved entries and unconnected pins; do not wire the deprecated connections_to_wire guide again.",
    });
    if let Err(reason) = area {
        response["drawing_area_unavailable"] = json!(reason);
    }
    if !response["connections_unresolved"]
        .as_array()
        .is_some_and(Vec::is_empty)
        || !response["unconnected_pins"]
            .as_array()
            .is_some_and(Vec::is_empty)
        || !response["no_connects_unresolved"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        response["next_steps"] = json!(
            "Wire the pins in unconnected_pins that the design needs, mark the rest no-connect, \
             and resolve the entries in connections_unresolved, with connect_to_net or \
             connect_pins."
        );
    }
    in_use.disclose(&mut response);
    Ok(CallToolResult::text(serde_json::to_string(&response)?))
}

/// Refuse a template whose component `footprint` or `pwr_flags`/`no_connects`
/// lists have the wrong JSON type, before anything is written. A malformed
/// value would otherwise be skipped without an unresolved entry.
fn validate_template_fields(tmpl: &serde_json::Value) -> Result<(), CallToolResult> {
    let id = tmpl["id"].as_str().unwrap_or("");
    if let Some(components) = tmpl["components"].as_array() {
        for (index, comp) in components.iter().enumerate() {
            if comp
                .get("footprint")
                .is_some_and(|value| value.as_str().is_none())
            {
                return Err(invalid_arg(
                    "template_id",
                    format!(
                        "template '{id}' field 'components[{index}].footprint' must be a string"
                    ),
                ));
            }
        }
    }
    for field in ["pwr_flags", "no_connects"] {
        let Some(value) = tmpl.get(field) else {
            continue;
        };
        let Some(entries) = value.as_array() else {
            return Err(invalid_arg(
                "template_id",
                format!("template '{id}' field '{field}' must be an array of strings"),
            ));
        };
        if entries.iter().any(|entry| entry.as_str().is_none()) {
            return Err(invalid_arg(
                "template_id",
                format!("template '{id}' field '{field}' must contain only strings"),
            ));
        }
    }
    Ok(())
}

/// Whether a tool result reports `mutation_outcome_uncertain`, so the write
/// may already be in the saved file.
fn is_uncertain_result(result: &CallToolResult) -> bool {
    serde_json::from_str::<serde_json::Value>(&crate::tools::sch_batch::error_text(result))
        .ok()
        .is_some_and(|body| body["error"]["kind"] == "mutation_outcome_uncertain")
}

/// The reason from an uncertain result, for `apply_template` to keep beside
/// its own target and completed work.
fn uncertain_reason(result: &CallToolResult) -> String {
    let text = crate::tools::sch_batch::error_text(result);
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|body| {
            body["error"]["reason"]
                .as_str()
                .or_else(|| body["message"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "the write may have landed".to_string())
}

/// Add `apply_template` context to an uncertain marker result, keeping the
/// error kind and message. Arrays under `markers_not_attempted` are merged.
fn merge_uncertain_fields(mut result: CallToolResult, fields: serde_json::Value) -> CallToolResult {
    let text = crate::tools::sch_batch::error_text(&result);
    let Ok(mut body) = serde_json::from_str::<serde_json::Value>(&text) else {
        return result;
    };
    let (Some(body_obj), Some(field_obj)) = (body.as_object_mut(), fields.as_object()) else {
        return result;
    };
    for (key, value) in field_obj {
        if key == "markers_not_attempted"
            && let Some(serde_json::Value::Object(existing)) = body_obj.get_mut(key)
            && let serde_json::Value::Object(new) = value
        {
            for (subkey, subvalue) in new {
                match (existing.get_mut(subkey), subvalue) {
                    (Some(serde_json::Value::Array(old)), serde_json::Value::Array(new_items)) => {
                        old.extend(new_items.iter().cloned())
                    }
                    _ => {
                        existing.insert(subkey.clone(), subvalue.clone());
                    }
                }
            }
            continue;
        }
        body_obj.insert(key.clone(), value.clone());
    }
    result.content = vec![crate::mcp::protocol::ToolContent::Text {
        text: body.to_string(),
    }];
    result
}

/// Fields `apply_template` adds to an uncertain marker result: the template
/// id, completed component and connection work, marker results already known,
/// the markers not attempted, and the drawing area reason when unreadable.
fn uncertain_marker_context(
    template_id: &str,
    placed: &[serde_json::Value],
    wiring: &TemplateWiring,
    power_flags: Option<(&[serde_json::Value], &[serde_json::Value])>,
    redundant_power_flags: Option<&[serde_json::Value]>,
    no_connects_not_attempted: &[&str],
    area_error: Option<&str>,
) -> serde_json::Value {
    let mut context = json!({
        "template": template_id,
        "components_placed": placed,
        "connections_made": wiring.made,
        "connections_unresolved": wiring.unresolved,
        "unconnected_pins": wiring.unconnected,
        "joined_existing_nets": wiring.joined_existing,
        "markers_not_attempted": {
            "power_flags": [],
            "no_connects": no_connects_not_attempted,
        },
    });
    if let Some(redundant) = redundant_power_flags {
        context["redundant_power_flags"] = json!(redundant);
    }
    if let Some((placed_flags, unresolved_flags)) = power_flags {
        context["power_flags_placed"] = json!(placed_flags);
        context["power_flags_unresolved"] = json!(unresolved_flags);
    }
    if let Some(reason) = area_error {
        context["drawing_area_unavailable"] = json!(reason);
    }
    context
}

/// An uncertain `PWR_FLAG` write, carrying completed marker results, the
/// uncertain net and pin, and the rails not yet attempted.
fn uncertain_power_flag_result(
    sch_path: &std::path::Path,
    net: &str,
    pin_label: &str,
    reason: &str,
    placed: &[serde_json::Value],
    unresolved: &[serde_json::Value],
    remaining_power_flags: &[String],
) -> CallToolResult {
    let result = crate::tools::mutation_outcome_uncertain(
        sch_path,
        "apply_template",
        format!(
            "PWR_FLAG for net '{net}' on {pin_label} may have been written: {reason}. \
             Inspect the sheet before retrying."
        ),
    );
    merge_uncertain_fields(
        result,
        json!({
            "power_flags_placed": placed,
            "power_flags_unresolved": unresolved,
            "no_connects_placed": [],
            "no_connects_unresolved": [],
            "uncertain_target": {
                "kind": "pwr_flag",
                "net": net,
                "pin": pin_label,
            },
            "markers_not_attempted": {
                "power_flags": remaining_power_flags,
                "no_connects": [],
            },
            "next_steps": "Inspect the saved sheet before retrying; do not apply the template again.",
        }),
    )
}

/// An uncertain no-connect write, carrying the target pins and what the helper
/// had resolved before the write.
fn uncertain_no_connect_result(
    sch_path: &std::path::Path,
    targets: &[String],
    reason: &str,
    placed: &[String],
    unresolved: &[serde_json::Value],
) -> CallToolResult {
    let target_list = targets.join(", ");
    let result = crate::tools::mutation_outcome_uncertain(
        sch_path,
        "apply_template",
        format!(
            "no-connect flags for {target_list} may have been written: {reason}. \
             Inspect the sheet before retrying."
        ),
    );
    merge_uncertain_fields(
        result,
        json!({
            "power_flags_placed": [],
            "power_flags_unresolved": [],
            "no_connects_placed": placed,
            "no_connects_unresolved": unresolved,
            "uncertain_target": {
                "kind": "no_connect",
                "pins": targets,
            },
            "markers_not_attempted": {
                "power_flags": [],
                "no_connects": [],
            },
            "next_steps": "Inspect the saved sheet before retrying; do not apply the template again.",
        }),
    )
}

/// Put a `PWR_FLAG` on each rail a template lists in `pwr_flags`, on one
/// connected pin of that rail. A rail whose saved net already has a
/// `power_out` pin, including an existing `PWR_FLAG`, is reported as
/// already driven without a write. Each flag is a separate write and a blocked
/// flag is reported, not fatal. A write that may have landed is returned as
/// an uncertain result for the caller to report.
async fn place_template_power_flags(
    sch_path: &std::path::Path,
    tmpl: &serde_json::Value,
    net_mappings: &std::collections::HashMap<String, String>,
    wiring: &TemplateWiring,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> Result<(Vec<serde_json::Value>, Vec<serde_json::Value>), CallToolResult> {
    let mut placed = Vec::new();
    let mut unresolved = Vec::new();
    let mut nets = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for template_net in tmpl["pwr_flags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|net| net.as_str())
    {
        let net = net_mappings
            .get(template_net)
            .cloned()
            .unwrap_or_else(|| template_net.to_string());
        if seen.insert(net.clone()) {
            nets.push(net);
        }
    }
    for (index, net) in nets.iter().enumerate() {
        let net = net.as_str();
        let pin = wiring
            .made
            .iter()
            .filter(|entry| entry["net"].as_str() == Some(net))
            .flat_map(|entry| entry["pins"].as_array().into_iter().flatten())
            .filter_map(|pin| pin.as_str())
            .find_map(|pin| {
                pin.split_once('.')
                    .map(|(reference, number)| (reference.to_string(), number.to_string()))
            });
        let Some((reference, pin_number)) = pin else {
            unresolved.push(json!({
                "net": net,
                "reason": "no connected pin on this net to carry PWR_FLAG"
            }));
            continue;
        };
        match power_outputs_on_saved_pin(sch_path, &reference, &pin_number) {
            Ok(drivers) if !drivers.is_empty() => {
                placed.push(json!({
                    "net": net,
                    "already_driven": true,
                    "driven_by": drivers,
                }));
                continue;
            }
            Ok(_) => {}
            Err(reason) => {
                unresolved.push(json!({
                    "net": net,
                    "reason": format!(
                        "could not check the saved sheet for a power output: {reason}"
                    )
                }));
                continue;
            }
        }
        // Put the flag on the pin tip with no stub: every wired pin already
        // has a label at the end of its stub, which blocks an outward stub.
        let args = json!({
            "schematic": sch_path.display().to_string(),
            "power_net": "PWR_FLAG",
            "reference": reference,
            "pin_number": pin_number,
            "stub_length": 0,
        });
        let result =
            copperpour_tools_schematic::tools::sch_wiring::handle_add_power_symbol(&args, ctx)
                .await;
        let pin_label = format!("{reference}.{pin_number}");
        match result {
            Ok(result) if !result.is_error => {
                let text = crate::tools::sch_batch::error_text(&result);
                match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(body) if body["already_connected"] == json!(true) => {
                        placed.push(json!({
                            "net": net,
                            "reference": pin_label,
                            "already_connected": true,
                            "existing_reference": body["existing_reference"],
                        }));
                    }
                    Ok(body) => {
                        let mut entry = json!({
                            "net": net,
                            "reference": pin_label,
                            "symbol": body["reference"],
                        });
                        for key in ["text_overlaps", "bounds_unresolved"] {
                            if let Some(value) = body.get(key)
                                && value.as_array().is_some_and(|items| !items.is_empty())
                            {
                                entry[key] = value.clone();
                            }
                        }
                        if let Some(assumed) = body.get("text_ratios") {
                            entry["text_ratios"] = assumed.clone();
                        }
                        placed.push(entry);
                    }
                    Err(_) => placed.push(json!({
                        "net": net,
                        "reference": pin_label
                    })),
                }
            }
            Ok(result) if is_uncertain_result(&result) => {
                return Err(uncertain_power_flag_result(
                    sch_path,
                    net,
                    &pin_label,
                    &uncertain_reason(&result),
                    &placed,
                    &unresolved,
                    &nets[index + 1..],
                ));
            }
            Ok(result) => unresolved.push(json!({
                "net": net,
                "reason": crate::tools::sch_batch::error_text(&result)
            })),
            Err(error) if crate::tools::readback_mismatch_path(&error).is_some() => {
                return Err(uncertain_power_flag_result(
                    sch_path,
                    net,
                    &pin_label,
                    &format!("{error:#}"),
                    &placed,
                    &unresolved,
                    &nets[index + 1..],
                ));
            }
            Err(error) => unresolved.push(json!({
                "net": net,
                "reason": format!("{error:#}")
            })),
        }
    }
    Ok((placed, unresolved))
}

/// `PWR_FLAG` symbols on a saved net where this template's wiring put a
/// `power_out` pin from one of its placed parts. ERC reports `pin_to_pin`
/// when a power output and a `PWR_FLAG` share a net, so the caller can delete
/// the reported flag. A template's order against an earlier one does not hide
/// the conflict.
fn redundant_power_flags(
    sch_path: &std::path::Path,
    tmpl: &serde_json::Value,
    ref_start: usize,
) -> Result<Vec<serde_json::Value>, String> {
    use crate::tools::sch_connectivity::{NetRoot, net_graph_for, saved_net_labels};
    use copperpour_sexp::schematic::extract_wires;

    let references: std::collections::HashSet<String> =
        template_references(tmpl, ref_start).into_values().collect();
    let (_, tree) = copperpour_sexp::schematic::read_schematic(sch_path)
        .map_err(|error| format!("could not read the schematic: {error:#}"))?;
    let labels = saved_net_labels(&tree);
    let mut graph = net_graph_for(&tree, &extract_wires(&tree), &labels);
    let mut template_output_roots: std::collections::HashSet<NetRoot> =
        std::collections::HashSet::new();
    let mut flags: Vec<(NetRoot, String)> = Vec::new();
    let mut drivers: Vec<(NetRoot, String)> = Vec::new();
    for (instance, pins) in crate::tools::placed_pins_for_power_drivers(&tree) {
        let is_flag = instance
            .lib_id
            .rsplit(':')
            .next()
            .is_some_and(|name| name == "PWR_FLAG");
        for (pin, transform) in pins {
            if pin.electrical_type != "power_out" {
                continue;
            }
            let (px, py) = crate::tools::sch_connectivity::schematic_pin_endpoint(&pin, transform);
            let root = graph.root_at(px, py);
            if is_flag {
                flags.push((root, instance.reference.clone()));
            } else {
                if references.contains(instance.reference.as_str()) {
                    template_output_roots.insert(root);
                }
                drivers.push((root, format!("{}.{}", instance.reference, pin.number)));
            }
        }
    }
    let mut entries: Vec<(String, String, Vec<String>)> = Vec::new();
    for (root, flag) in flags {
        if !template_output_roots.contains(&root) {
            continue;
        }
        let mut driven_by: Vec<String> = drivers
            .iter()
            .filter(|(driver_root, _)| *driver_root == root)
            .map(|(_, label)| label.clone())
            .collect();
        if driven_by.is_empty() {
            continue;
        }
        driven_by.sort();
        driven_by.dedup();
        let net = graph.name_of_root(root).unwrap_or_default();
        entries.push((net, flag, driven_by));
    }
    entries.sort();
    entries.dedup();
    Ok(entries
        .into_iter()
        .map(|(net, flag, driven_by)| json!({"net": net, "flag": flag, "driven_by": driven_by}))
        .collect())
}

/// The saved `power_out` pins on the same net as the pin `reference.pin_number`.
/// An existing `PWR_FLAG` has a `power_out` pin and is reported here too.
fn power_outputs_on_saved_pin(
    sch_path: &std::path::Path,
    reference: &str,
    pin_number: &str,
) -> Result<Vec<String>, String> {
    use crate::tools::sch_connectivity::{net_graph_for, saved_net_labels};
    use copperpour_sexp::schematic::extract_wires;

    let (_, tree) = copperpour_sexp::schematic::read_schematic(sch_path)
        .map_err(|error| format!("could not read the schematic: {error:#}"))?;
    let labels = saved_net_labels(&tree);
    let mut graph = net_graph_for(&tree, &extract_wires(&tree), &labels);
    let placed = crate::tools::PlacedPins::new(&tree);
    let pin = placed
        .resolve(reference, pin_number)
        .map_err(|refusal| refusal.describe())?;
    let (x, y) = graph.pin_position(&pin.pin, pin.t);
    let target_root = graph.root_at(x, y);
    let mut drivers = Vec::new();
    for (instance, pins) in crate::tools::placed_pins_for_power_drivers(&tree) {
        for (pin, transform) in pins {
            if pin.electrical_type != "power_out" {
                continue;
            }
            let (px, py) = crate::tools::sch_connectivity::schematic_pin_endpoint(&pin, transform);
            if graph.root_at(px, py) == target_root {
                drivers.push(format!("{}.{}", instance.reference, pin.number));
            }
        }
    }
    drivers.sort();
    drivers.dedup();
    Ok(drivers)
}

/// Mark each pin a template lists in `no_connects` with a no-connect flag,
/// unless template wiring already connected it. Named pins go to the batch
/// handler so it checks saved connectivity, and only markers it wrote are
/// reported as placed. A write that may have landed is returned as an
/// uncertain result for the caller to report.
async fn place_template_no_connects(
    sch_path: &std::path::Path,
    tmpl: &serde_json::Value,
    ref_start: usize,
    wiring: &TemplateWiring,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> Result<(Vec<String>, Vec<serde_json::Value>), CallToolResult> {
    use std::collections::{HashMap, HashSet};

    let mut placed = Vec::new();
    let mut unresolved = Vec::new();
    let entries: Vec<&str> = tmpl["no_connects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str())
        .collect();
    if entries.is_empty() {
        return Ok((placed, unresolved));
    }
    let (_, tree) = match copperpour_sexp::schematic::read_schematic(sch_path) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok((
                placed,
                vec![json!({"reason": format!("could not read the schematic: {error:#}")})],
            ));
        }
    };
    let references = template_references(tmpl, ref_start);
    let placed_set: HashSet<&String> = references.values().collect();
    let mut pins: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (instance, instance_pins) in crate::tools::placed_pins_by_reference(&tree) {
        if placed_set.contains(&instance.reference) {
            pins.entry(instance.reference.clone()).or_default().extend(
                instance_pins
                    .iter()
                    .map(|(pin, _)| (pin.number.clone(), pin.name.clone())),
            );
        }
    }
    let wired: HashSet<(String, String)> = wiring
        .made
        .iter()
        .flat_map(|entry| entry["pins"].as_array().into_iter().flatten())
        .filter_map(|pin| pin.as_str())
        .filter_map(|pin| {
            pin.split_once('.')
                .map(|(reference, number)| (reference.to_string(), number.to_string()))
        })
        .collect();
    let placed_pins = crate::tools::PlacedPins::new(&tree);
    let mut targets: Vec<(String, String, String)> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for entry in entries {
        let resolved = resolve_template_endpoint(entry, &references, &pins);
        let Ok(resolved_pins) = resolved else {
            unresolved.push(json!({
                "pin": entry,
                "reason": resolved.unwrap_err()
            }));
            continue;
        };
        for (reference, number) in resolved_pins {
            if !seen.insert((reference.clone(), number.clone())) {
                continue;
            }
            let pin_label = format!("{reference}.{number}");
            if wired.contains(&(reference.clone(), number.clone())) {
                unresolved.push(json!({
                    "pin": pin_label,
                    "reason": "the template wiring already connected this pin"
                }));
                continue;
            }
            match placed_pins.resolve(&reference, &number) {
                Ok(_) => targets.push((pin_label, reference, number)),
                Err(refusal) => unresolved.push(json!({
                    "pin": pin_label,
                    "reason": refusal.describe()
                })),
            }
        }
    }
    if targets.is_empty() {
        return Ok((placed, unresolved));
    }
    let args = json!({
        "schematic": sch_path.display().to_string(),
        "pins": targets
            .iter()
            .map(|(_, reference, pin_number)| {
                json!({ "reference": reference, "pin_number": pin_number })
            })
            .collect::<Vec<_>>(),
    });
    let target_pins: Vec<String> = targets.iter().map(|(pin, _, _)| pin.clone()).collect();
    let result = match copperpour_tools_schematic::tools::sch_wiring::handle_batch_add_no_connect(
        &args, ctx,
    )
    .await
    {
        Ok(result) if result.is_error && is_uncertain_result(&result) => {
            return Err(uncertain_no_connect_result(
                sch_path,
                &target_pins,
                &uncertain_reason(&result),
                &placed,
                &unresolved,
            ));
        }
        Ok(result) if !result.is_error => result,
        Ok(result) => {
            let reason = crate::tools::sch_batch::error_text(&result);
            unresolved.push(json!({"reason": reason}));
            return Ok((placed, unresolved));
        }
        Err(error) if crate::tools::readback_mismatch_path(&error).is_some() => {
            return Err(uncertain_no_connect_result(
                sch_path,
                &target_pins,
                &format!("{error:#}"),
                &placed,
                &unresolved,
            ));
        }
        Err(error) => {
            unresolved.push(json!({"reason": format!("{error:#}")}));
            return Ok((placed, unresolved));
        }
    };
    let text = crate::tools::sch_batch::error_text(&result);
    let Ok(body) = serde_json::from_str::<serde_json::Value>(&text) else {
        placed = targets.iter().map(|(pin, _, _)| pin.clone()).collect();
        return Ok((placed, unresolved));
    };
    let added: HashSet<String> = body["added"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(format!(
                "{}.{}",
                item["reference"].as_str()?,
                item["pin_number"].as_str()?
            ))
        })
        .collect();
    let mut skipped: HashSet<String> = HashSet::new();
    for item in body["skipped"].as_array().into_iter().flatten() {
        if let (Some(reference), Some(number)) =
            (item["reference"].as_str(), item["pin_number"].as_str())
        {
            let pin = format!("{reference}.{number}");
            skipped.insert(pin.clone());
            unresolved.push(json!({"pin": pin, "reason": item["reason"]}));
        }
    }
    for error in body["errors"].as_array().into_iter().flatten() {
        if let Some(error) = error.as_str() {
            unresolved.push(json!({"reason": error}));
        }
    }
    let already_present = body["already_present"].as_u64().unwrap_or(0) as usize;
    placed = targets
        .iter()
        .map(|(pin, _, _)| pin.clone())
        .filter(|pin| added.contains(pin))
        .collect();
    let remaining: Vec<String> = targets
        .iter()
        .map(|(pin, _, _)| pin.clone())
        .filter(|pin| !added.contains(pin) && !skipped.contains(pin))
        .collect();
    if remaining.len() == already_present {
        for pin in remaining {
            unresolved.push(json!({
                "pin": pin,
                "reason": "the sheet already has a no-connect flag on this pin; nothing was written"
            }));
        }
    } else {
        if already_present > 0 {
            unresolved.push(json!({
                "reason": format!("{already_present} no-connect flags were already present on the sheet")
            }));
        }
        unresolved.push(json!({
            "reason": format!(
                "wrote {} of {} no-connect flags; inspect the sheet before retrying",
                placed.len(),
                targets.len()
            )
        }));
    }
    Ok((placed, unresolved))
}

/// What [`wire_template_connections`] did: each map entry it wired, with the
/// net and placed pins, each it could not, with why, and the template's
/// placed pins no entry reached.
struct TemplateWiring {
    made: Vec<serde_json::Value>,
    unresolved: Vec<serde_json::Value>,
    unconnected: Vec<String>,
    /// Template nets the caller did not map that already exist in the
    /// schematic, so the template's parts were joined to them.
    joined_existing: Vec<String>,
}

/// A placed pin: its symbol's reference and the pin number.
type TemplatePin = (String, String);

/// Template-local references to placed ones. The template's k-th part with
/// prefix `R` is `R{k}` in its connection map and `R{ref_start + k - 1}` on
/// the sheet, matching the placement loop. A bare prefix (`J`) names the
/// template's only part with that prefix.
fn template_references(
    tmpl: &serde_json::Value,
    ref_start: usize,
) -> std::collections::HashMap<String, String> {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut references = std::collections::HashMap::new();
    for comp in tmpl["components"].as_array().into_iter().flatten() {
        let prefix = comp["ref_prefix"].as_str().unwrap_or("U");
        for _ in 0..comp["quantity"].as_u64().unwrap_or(1) {
            let k = counts.entry(prefix.to_string()).or_insert(0);
            *k += 1;
            references.insert(
                format!("{prefix}{k}"),
                format!("{prefix}{}", ref_start + *k - 1),
            );
        }
    }
    for (prefix, count) in counts {
        if count == 1 {
            references.insert(prefix.clone(), format!("{prefix}{ref_start}"));
        }
    }
    references
}

/// The placed pins a map endpoint such as `R1.2`, `J.VBUS` or `U.VDD` names:
/// the pin with that number, or else every pin with that name, as in "all VDD
/// pins to 3.3V".
fn resolve_template_endpoint(
    endpoint: &str,
    references: &std::collections::HashMap<String, String>,
    pins: &std::collections::HashMap<String, Vec<(String, String)>>,
) -> Result<Vec<TemplatePin>, String> {
    let (local, pin) = endpoint
        .split_once('.')
        .ok_or_else(|| format!("'{endpoint}' names no pin"))?;
    let reference = references
        .get(local)
        .ok_or_else(|| format!("the template has no part '{local}'"))?;
    let symbol_pins = pins
        .get(reference)
        .ok_or_else(|| format!("{reference} has no resolvable pins on the sheet"))?;
    if symbol_pins.iter().any(|(number, _)| number == pin) {
        return Ok(vec![(reference.clone(), pin.to_string())]);
    }
    let named: Vec<TemplatePin> = symbol_pins
        .iter()
        .filter(|(_, name)| name == pin)
        .map(|(number, _)| (reference.clone(), number.clone()))
        .collect();
    if named.is_empty() {
        Err(format!("{reference} has no pin numbered or named '{pin}'"))
    } else {
        Ok(named)
    }
}

struct TemplateWiringPlan {
    pins: std::collections::HashMap<String, Vec<(String, String)>>,
    nets: std::collections::BTreeMap<String, Vec<TemplatePin>>,
    made: Vec<serde_json::Value>,
    unresolved: Vec<serde_json::Value>,
}

/// Resolve the template's connection map before measuring or writing its labels.
///
/// Entries take four shapes: `from` a pin `to_net` a net; `from` a pin `via` a
/// two-pin part (pin 1 on the `from` side, pin 2 on `to_net`); `from` a pin
/// `to` another pin; and `from` an outside signal (no `.`) `to` a pin. Nets go
/// through `net_mappings`; a net between two template pins is named after
/// the first pin number, such as `J1_A5`.
fn plan_template_connections(
    tree: &copperpour_sexp::SexpNode,
    tmpl: &serde_json::Value,
    net_mappings: &std::collections::HashMap<String, String>,
    ref_start: usize,
) -> TemplateWiringPlan {
    use std::collections::{BTreeMap, HashMap, HashSet};

    let references = template_references(tmpl, ref_start);
    let placed: HashSet<&String> = references.values().collect();
    let mut pins: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (instance, instance_pins) in crate::tools::placed_pins_by_reference(tree) {
        if placed.contains(&instance.reference) {
            pins.entry(instance.reference.clone()).or_default().extend(
                instance_pins
                    .iter()
                    .map(|(pin, _)| (pin.number.clone(), pin.name.clone())),
            );
        }
    }
    let mapped = |net: &str| {
        net_mappings
            .get(net)
            .cloned()
            .unwrap_or_else(|| net.to_string())
    };
    // A library may repeat a pin name on distinct physical pins (e.g. USB D+).
    // Only the reference and pin number identify the endpoint constraint.
    let local_net = |(reference, number): &TemplatePin| format!("{reference}_{number}");
    let endpoint = |e: &str| resolve_template_endpoint(e, &references, &pins);

    let mut nets: BTreeMap<String, Vec<TemplatePin>> = BTreeMap::new();
    let mut made = Vec::new();
    let mut unresolved = Vec::new();
    for conn in tmpl["connections"].as_array().into_iter().flatten() {
        let Some(from) = conn["from"].as_str().filter(|from| !from.trim().is_empty()) else {
            unresolved.push(json!({"connection":conn,"reason":"connection field 'from' must be a nonempty string"}));
            continue;
        };
        if let Some(field) = ["to", "to_net", "via"].into_iter().find(|field| {
            conn.get(*field)
                .is_some_and(|value| value.as_str().is_none_or(|value| value.trim().is_empty()))
        }) {
            unresolved.push(json!({"connection":conn,"reason":format!("connection field '{field}' must be a nonempty string")}));
            continue;
        }
        let groups: Result<Vec<(String, Vec<TemplatePin>)>, String> = (|| {
            match (
            conn["to_net"].as_str(),
            conn["to"].as_str(),
            conn["via"].as_str(),
        ) {
            (Some(to_net), None, None) => Ok(vec![(mapped(to_net), endpoint(from)?)]),
            (Some(to_net), None, Some(via)) => {
                let start = endpoint(from)?;
                let inner = local_net(&start[0]);
                let mut first = start;
                first.extend(endpoint(&format!("{via}.1"))?);
                Ok(vec![
                    (inner, first),
                    (mapped(to_net), endpoint(&format!("{via}.2"))?),
                ])
            }
            (None, Some(to), None) if from.contains('.') => {
                let mut start = endpoint(from)?;
                let inner = local_net(&start[0]);
                start.extend(endpoint(to)?);
                Ok(vec![(inner, start)])
            }
            (None, Some(to), None) => Ok(vec![(mapped(from), endpoint(to)?)]),
            _ => Err("connection fields 'to', 'to_net' and 'via' must describe exactly one supported route".to_string()),
        }
        })();
        match groups {
            Ok(groups) => {
                for (net, net_pins) in groups {
                    made.push(json!({
                        "connection": conn,
                        "net": net,
                        "pins": net_pins.iter().map(|(r, n)| format!("{r}.{n}")).collect::<Vec<_>>(),
                    }));
                    nets.entry(net).or_default().extend(net_pins);
                }
            }
            Err(reason) => unresolved.push(json!({ "connection": conn, "reason": reason })),
        }
    }

    // Pin-pair entries describe one logical net even when their generated names
    // differ. A connected generated group takes an explicit name when present.
    let named: HashSet<String> = made
        .iter()
        .filter_map(|entry| template_connection_net(&entry["connection"]).map(&mapped))
        .collect();
    let generated = nets
        .keys()
        .filter(|net| !named.contains(*net))
        .cloned()
        .collect();
    normalize_template_nets(&mut nets, &mut made, generated);

    // One pin may have at most one planned net. Name order makes conflict
    // reporting deterministic; no connection is claimed until batch readback.
    let mut owner: HashMap<TemplatePin, String> = HashMap::new();
    for (net, net_pins) in &mut nets {
        net_pins.retain(|pin| match owner.get(pin) {
            Some(first) if first != net => {
                unresolved.push(json!({
                    "reason": format!(
                        "pin {}.{} is requested by both net '{first}' and net '{net}'; skipped \
                         '{net}' because one pin cannot carry two nets",
                        pin.0, pin.1
                    )
                }));
                false
            }
            _ => {
                owner.insert(pin.clone(), net.clone());
                true
            }
        });
    }
    TemplateWiringPlan {
        pins,
        nets,
        made,
        unresolved,
    }
}

/// Draw the saved template's connections with a 2.54 mm stub and a label per pin.
async fn wire_template_connections(
    sch_path: &std::path::Path,
    tmpl: &serde_json::Value,
    net_mappings: &std::collections::HashMap<String, String>,
    ref_start: usize,
    existing_nets: &std::collections::HashSet<String>,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<TemplateWiring> {
    use std::collections::{HashMap, HashSet};

    let (_, tree) = copperpour_sexp::schematic::read_schematic(sch_path)?;
    let TemplateWiringPlan {
        pins,
        mut nets,
        mut made,
        mut unresolved,
    } = plan_template_connections(&tree, tmpl, net_mappings, ref_start);
    let mut wired: HashMap<TemplatePin, String> = HashMap::new();
    let mut wiring_errors: Vec<String> = Vec::new();
    let mut written_nets: Vec<String> = Vec::new();
    for (net, net_pins) in &mut nets {
        net_pins.sort();
        net_pins.dedup();
        if net_pins.is_empty() {
            continue;
        }
        let args = json!({
            "schematic": sch_path.display().to_string(),
            "net": net,
            "pins": net_pins
                .iter()
                .map(|(reference, number)| json!({ "reference": reference, "pin_number": number }))
                .collect::<Vec<_>>(),
            "stub_length": 2.54,
            "direction": "auto",
            "label_type": "net_label",
        });
        let done = |written: &[String]| {
            if written.is_empty() {
                "no net was written".to_string()
            } else {
                format!("nets already written: {}", written.join(", "))
            }
        };
        #[cfg(all(test, unix))]
        let restore = tests::deny_net_read(sch_path);
        let result = crate::tools::sch_batch::handle_batch_connect_to_net(&args, ctx).await;
        #[cfg(all(test, unix))]
        if let Some(mode) = restore {
            std::fs::set_permissions(sch_path, mode).unwrap();
        }
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                anyhow::bail!(
                    "connecting net '{net}' failed ({}): {error:#}",
                    done(&written_nets)
                )
            }
        };
        let text = crate::tools::sch_batch::error_text(&result);
        if result.is_error {
            unresolved.push(json!({"net": net, "reason": text}));
            continue;
        }
        let body: serde_json::Value = serde_json::from_str(&text)?;
        // Count only nets the batch reports as applied.
        if body["added"]
            .as_array()
            .is_some_and(|added| !added.is_empty())
        {
            written_nets.push(net.clone());
        }
        for added in body["added"].as_array().into_iter().flatten() {
            if let (Some(reference), Some(pin)) =
                (added["reference"].as_str(), added["pin"].as_str())
            {
                wired.insert((reference.to_string(), pin.to_string()), net.clone());
            }
        }
        for error in body["errors"].as_array().into_iter().flatten() {
            if let Some(error) = error.as_str() {
                wiring_errors.push(format!("{net}: {error}"));
            }
        }
    }
    verify_template_wiring(sch_path, &wired).map_err(|error| {
        anyhow::anyhow!(
            "{error:#}; nets already written: {}",
            written_nets.join(", ")
        )
    })?;
    let mut unconnected: Vec<String> = pins
        .iter()
        .flat_map(|(reference, symbol_pins)| {
            symbol_pins
                .iter()
                .filter(|(number, _)| !wired.contains_key(&(reference.clone(), number.clone())))
                .map(move |(number, _)| format!("{reference}.{number}"))
        })
        .collect();
    unconnected.sort();
    unconnected.dedup();
    for error in wiring_errors {
        unresolved.push(json!({ "reason": error }));
    }
    // `connections_made` lists only the pins the wiring connected; the pins of
    // an entry that were not connected are named beside them.
    for entry in &mut made {
        let pins: Vec<String> = entry["pins"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pin| pin.as_str().map(str::to_string))
            .collect();
        let (connected, missing): (Vec<String>, Vec<String>) = pins.into_iter().partition(|pin| {
            pin.split_once('.').is_some_and(|(r, n)| {
                wired
                    .get(&(r.to_string(), n.to_string()))
                    .is_some_and(|net| entry["net"].as_str() == Some(net.as_str()))
            })
        });
        entry["pins"] = json!(connected);
        if !missing.is_empty() {
            entry["not_connected"] = json!(missing);
        }
    }
    // Disclose only joins established by saved readback, including generated
    // names. An applied explicit mapping acknowledges its destination name.
    let acknowledged: HashSet<String> = made
        .iter()
        .filter(|entry| {
            entry["pins"]
                .as_array()
                .is_some_and(|pins| !pins.is_empty())
        })
        .filter_map(|entry| {
            let original = template_connection_net(&entry["connection"])?;
            let destination = net_mappings.get(original)?;
            (entry["net"].as_str() == Some(destination.as_str())).then(|| destination.clone())
        })
        .collect();
    let joined_existing = wired
        .values()
        .filter(|net| existing_nets.contains(*net) && !acknowledged.contains(*net))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(TemplateWiring {
        made,
        unresolved,
        unconnected,
        joined_existing,
    })
}

/// The explicit net named by a connection, before caller mappings.
fn template_connection_net(connection: &serde_json::Value) -> Option<&str> {
    connection["to_net"].as_str().or_else(|| {
        let from = connection["from"].as_str()?;
        (connection["to"].is_string() && !from.contains('.')).then_some(from)
    })
}

/// Merge groups linked through shared pins without turning generated names into
/// competing electrical constraints. Distinct explicit names stay separate for
/// the conflict check; otherwise prefer an explicit name, then name order.
fn normalize_template_nets(
    nets: &mut std::collections::BTreeMap<String, Vec<TemplatePin>>,
    made: &mut [serde_json::Value],
    mut generated: std::collections::BTreeSet<String>,
) {
    while let Some((from, to)) = generated.iter().find_map(|from| {
        let pins = nets.get(from)?;
        nets.iter()
            .filter(|(to, other)| {
                *to != from
                    && (!generated.contains(*to) || *to < from)
                    && other.iter().any(|pin| pins.contains(pin))
            })
            .min_by_key(|(to, _)| (generated.contains(*to), *to))
            .map(|(to, _)| (from.clone(), to.clone()))
    }) {
        let pins = nets.remove(&from).expect("planned generated net");
        nets.get_mut(&to).expect("planned target net").extend(pins);
        generated.remove(&from);
        for entry in made.iter_mut() {
            if entry["net"].as_str() == Some(from.as_str()) {
                entry["net"] = json!(to);
            }
        }
    }
}

/// Confirm the requested named label and each claimed pin share a saved net root.
/// Compare identities because KiCad may report another, higher-priority alias.
fn verify_template_wiring(
    path: &std::path::Path,
    wired: &std::collections::HashMap<TemplatePin, String>,
) -> anyhow::Result<()> {
    use crate::tools::sch_connectivity::saved_net_labels;
    use copperpour_sexp::schematic::extract_wires;
    let (_, tree) = copperpour_sexp::schematic::read_schematic(path)?;
    let labels = saved_net_labels(&tree);
    let mut graph =
        crate::tools::sch_connectivity::net_graph_for(&tree, &extract_wires(&tree), &labels);
    let placed = crate::tools::PlacedPins::new(&tree);
    for ((reference, number), net) in wired {
        let pin = placed
            .resolve(reference, number)
            .map_err(|error| anyhow::anyhow!(error.describe()))?;
        let (x, y) = graph.pin_position(&pin.pin, pin.t);
        let root = graph.root_at(x, y);
        anyhow::ensure!(
            labels
                .iter()
                .any(|label| label.net == *net && graph.root_at(label.x, label.y) == root),
            "saved readback did not connect {reference}.{number} to '{net}'"
        );
    }
    Ok(())
}

async fn handle_list_categories(
    _args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let templates = load_all_templates().await;
    let mut categories: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for tmpl in &templates {
        let cat = tmpl["category"]
            .as_str()
            .unwrap_or("uncategorized")
            .to_string();
        *categories.entry(cat).or_insert(0) += 1;
    }

    let mut sorted: Vec<_> = categories.into_iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "categories": sorted.iter().map(|(cat, count)| json!({"category": cat, "count": count})).collect::<Vec<_>>(),
            "total_templates": templates.len()
        }))
        .unwrap(),
    ))
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Room beyond a part's pins for a 2.54 mm stub and a short label such as
/// `VCC_3V3`; the least [`label_room`] gives.
const LABEL_ROOM: f64 = 12.7;
/// Vertical space between parts in a column, for the stubs and labels of
/// pins that face each other.
const ROW_GAP: f64 = 10.16;

/// Room beside a part for a stub and the widest of `nets`' labels, as KiCad
/// draws a net label at the default 1.27 mm size; at least [`LABEL_ROOM`].
fn label_room<'a>(nets: impl Iterator<Item = &'a str>) -> f64 {
    nets.filter_map(|net| {
        let label = copperpour_sexp::parse_sexp(&format!(
            "(label {} (at 0 0 0) (effects (font (size 1.27 1.27)) (justify left bottom)))",
            copperpour_sexp::title_block::quote(net)
        ))
        .ok()?;
        let extent = copperpour_sexp::text_bounds::label_extent(
            &label,
            copperpour_sexp::schematic::LabelKind::NetLabel,
        )?;
        Some(2.54 + extent.bounds.max_x - extent.bounds.min_x)
    })
    .fold(LABEL_ROOM, f64::max)
}

/// Origins for parts whose bounds around their own origin are `extents`: a
/// column down from `origin`, continued in a new column to the right, level
/// with the first part's top, where the next part would reach the frame's
/// bottom or the title block. Labels run sideways, so each part keeps `room`
/// beside it and [`LABEL_ROOM`] above and below, inside the frame and clear of
/// the title block. `Err` is the first part that cannot fit and the frame edge
/// it would come too close to; an unknown `area` leaves the column unbounded.
fn template_layout(
    extents: &[copperpour_sexp::bounds::Bbox],
    origin: (f64, f64),
    area: Option<copperpour_sexp::drawing_sheet::DrawingArea>,
    room: f64,
) -> Result<Vec<(f64, f64)>, (usize, &'static str)> {
    let grid = |v: f64| ((v / 1.27) - 1e-6).ceil() * 1.27;
    let top_edge = origin.1 + extents.first().map_or(0.0, |e| e.1);
    let (mut x, mut bottom, mut right) = (origin.0, None::<f64>, f64::NEG_INFINITY);
    let mut spots = Vec::new();
    for (index, &(min_x, min_y, max_x, max_y)) in extents.iter().enumerate() {
        let mut y = bottom.map_or(origin.1, |bottom| grid(bottom + ROW_GAP - min_y));
        if let Some(area) = area {
            let (left, top, frame_right, frame_bottom) = area.frame;
            let title = area.title_block;
            let floor = |x: f64| {
                if x + max_x + room > title.0 {
                    title.1 - LABEL_ROOM
                } else {
                    frame_bottom - LABEL_ROOM
                }
            };
            if bottom.is_some() && y + max_y > floor(x) {
                let reach = extents[index..].iter().map(|e| e.0).fold(0.0, f64::min);
                x = grid(right + 2.0 * room - reach);
                y = grid(top_edge - min_y);
            }
            let crossed = [
                (x + min_x < left + room, "left edge"),
                (x + max_x > frame_right - room, "right edge"),
                (y + min_y < top + LABEL_ROOM, "top edge"),
                (y + max_y > floor(x), "bottom edge or title block"),
            ]
            .into_iter()
            .find(|(crossed, _)| *crossed);
            if let Some((_, edge)) = crossed {
                return Err((index, edge));
            }
        }
        bottom = Some(y + max_y);
        right = right.max(x + max_x);
        spots.push((x, y));
    }
    Ok(spots)
}

/// Find the next available reference number by scanning existing references in the schematic.
fn find_next_ref_number(content: &str) -> usize {
    let mut max_ref = 0usize;
    let mut pos = 0;
    while let Some(ref_pos) = content[pos..].find("(reference \"") {
        let abs = pos + ref_pos + 12;
        if let Some(end) = content[abs..].find('"') {
            let reference = &content[abs..abs + end];
            // Extract the numeric suffix
            let num_str: String = reference
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(num) = num_str.parse::<usize>()
                && num > max_ref
            {
                max_ref = num;
            }
        }
        pos = abs + 1;
    }
    max_ref + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::tools::{KICAD_ENV_LOCK, ServerConfig};
    use std::path::Path;
    use std::sync::Arc;

    #[test]
    fn builtin_templates_ship_footprints_and_power_flags() {
        for tmpl in builtin_templates() {
            let id = tmpl["id"].as_str().unwrap();
            for comp in tmpl["components"].as_array().unwrap() {
                assert!(
                    comp["footprint"]
                        .as_str()
                        .is_some_and(|footprint| !footprint.is_empty()),
                    "{id}: component {:?} has no footprint",
                    comp["lib_id"]
                );
            }
            let nets: std::collections::HashSet<&str> = tmpl["connections"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|connection| connection["to_net"].as_str())
                .collect();
            for net in tmpl["pwr_flags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|net| net.as_str())
            {
                assert!(
                    nets.contains(net),
                    "{id}: PWR_FLAG net '{net}' is not named by any connection"
                );
            }
            for pin in tmpl["no_connects"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|pin| pin.as_str())
            {
                let (local, number) = pin.split_once('.').unwrap();
                assert!(
                    !local.is_empty() && !number.is_empty(),
                    "{id}: no_connect '{pin}' must name a part and a pin"
                );
            }
        }
    }

    #[test]
    fn builtin_stm32_template_footprints_match_their_symbol_pins() {
        let stm32 = builtin_templates()
            .into_iter()
            .find(|tmpl| tmpl["id"].as_str() == Some("stm32_minimal"))
            .unwrap();
        let components = stm32["components"].as_array().unwrap();
        let crystal = components
            .iter()
            .find(|comp| comp["ref_prefix"].as_str() == Some("Y"))
            .unwrap();
        assert!(
            crystal["footprint"]
                .as_str()
                .unwrap()
                .contains("Crystal_SMD_5032-2Pin"),
            "{crystal}"
        );
        let swd = components
            .iter()
            .find(|comp| comp["ref_prefix"].as_str() == Some("J"))
            .unwrap();
        assert!(
            swd["footprint"]
                .as_str()
                .unwrap()
                .contains("PinHeader_2x05_P1.27mm"),
            "{swd}"
        );
    }

    #[test]
    fn template_readback_requires_the_claimed_label_to_name_the_saved_pin() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("opamp_stage.kicad_sch");
        let wired = std::collections::HashMap::from([(
            ("J2".to_owned(), "1".to_owned()),
            "TOLERANT_OUT".to_owned(),
        )]);
        std::fs::write(
            &path,
            include_str!(
                "../../../copperpour-core/tests/fixtures/label_attachment_kicad10/exact/opamp_stage.kicad_sch"
            ),
        )
        .unwrap();
        verify_template_wiring(&path, &wired).unwrap();
        std::fs::write(
            &path,
            include_str!(
                "../../../copperpour-core/tests/fixtures/label_attachment_kicad10/offset/opamp_stage.kicad_sch"
            ),
        )
        .unwrap();
        assert_eq!(
            verify_template_wiring(&path, &wired)
                .unwrap_err()
                .to_string(),
            "saved readback did not connect J2.1 to 'TOLERANT_OUT'"
        );
    }

    /// Runs `test` again in a child process whose `HOME` and `APPDATA` are a
    /// fresh directory, and returns whether this is that child. Setting them
    /// in this process moved every parallel test's lock directory into a
    /// directory that was then deleted (#160).
    fn in_isolated_home(test: &str) -> bool {
        const CHILD: &str = "COPPERPOUR_TEST_TEMPLATE_HOME_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        // The child inherits the `KICAD*_DIR` variables other tests set.
        let _guard = KICAD_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let kicad_config = home.path().join("kicad-config");
        std::fs::create_dir_all(&kicad_config).unwrap();
        // Drain output to disk so a failing child cannot block on a full pipe.
        let log = home.path().join("child.log");
        let output = std::fs::File::create(&log).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .env("APPDATA", home.path())
            .env("HOME", home.path())
            .env("KICAD_CONFIG_HOME", &kicad_config)
            .env(crate::app_dirs::HOME_OVERRIDE, home.path())
            .env("COPPERPOUR_STATE_DIR", home.path().join("state"))
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "{test} child timed out: {}",
                    std::fs::read_to_string(log).unwrap()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let output = std::fs::read_to_string(log).unwrap();
        assert!(status.success() && output.contains("1 passed"), "{output}");
        false
    }

    use copperpour_tool_api::test_support::test_ctx_arc as test_ctx;

    /// Run only inside [`in_isolated_home`], since it writes a user template.
    fn template_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let template_dir = user_templates_dir().unwrap();
        std::fs::create_dir_all(&template_dir).unwrap();
        std::fs::write(
            template_dir.join("one_resistor.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_one_resistor",
                "name": "One resistor",
                "description": "Hermetic placement fixture",
                "category": "test",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k"}
                ],
                "connections": [],
                "design_notes": "test"
            }))
            .unwrap(),
        )
        .unwrap();

        // A real KiCad schematic fixture, including a fully embedded
        // Device:R definition, makes this independent of a KiCad installation.
        let schematic = dir.path().join("derived_lib_name.kicad_sch");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../copperpour-core/tests/fixtures/derived_lib_name.kicad_sch"
            ),
            &schematic,
        )
        .unwrap();
        std::fs::write(dir.path().join("derived_lib_name.kicad_pro"), "{}\n").unwrap();

        (dir, schematic)
    }

    async fn call_registered(
        definitions: Vec<ToolDef>,
        name: &str,
        args: serde_json::Value,
        ctx: Arc<ToolContext>,
    ) -> CallToolResult {
        let tool = definitions
            .into_iter()
            .find(|tool| tool.name == name)
            .expect("registered tool");
        (tool.handler)(&args, ctx).await.unwrap()
    }

    async fn served_refusal(
        handler: &crate::mcp::handler::McpHandler,
        name: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}
            }))
            .await
            .unwrap();
        let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
        assert!(result.is_error, "{result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text: {result:?}");
        };
        serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}"))
    }

    fn project_snapshot(
        dir: &Path,
    ) -> std::collections::BTreeMap<std::ffi::OsString, Option<Vec<u8>>> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let bytes = entry
                    .file_type()
                    .unwrap()
                    .is_file()
                    .then(|| std::fs::read(entry.path()).unwrap());
                (entry.file_name(), bytes)
            })
            .collect()
    }

    #[tokio::test]
    async fn designator_preflight_blocks_an_unparseable_candidate_without_writing() {
        if !in_isolated_home(
            "tools::templates::tests::designator_preflight_blocks_an_unparseable_candidate_without_writing",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        let source = std::fs::read_to_string(&schematic).unwrap();
        // The saved input can be parsed, but the typed editor emits the
        // decoded mirror value as a bare token when it builds the candidate.
        let malformed = source.replacen(
            "(lib_id \"Device:R\")",
            "(lib_id \"Device:R\") (mirror \"(\")",
            1,
        );
        assert_ne!(malformed, source);
        std::fs::write(&schematic, malformed).unwrap();
        let before = project_snapshot(dir.path());
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        for (tool, arguments) in [
            (
                "add_schematic_component",
                json!({"schematic": schematic, "lib_id": "Device:R", "reference": "R100",
                    "x": 101.6, "y": 25.4}),
            ),
            (
                "apply_template",
                json!({"schematic": schematic, "template_id": "test_one_resistor",
                    "ref_start": 100}),
            ),
        ] {
            let body = served_refusal(&handler, tool, arguments).await;
            assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
            assert_eq!(body["error"]["operation"], tool, "{body}");
            let diagnostic = body["message"].as_str().unwrap();
            assert!(
                diagnostic.starts_with(
                    "the schematic could not be read for its designators: Parse error at offset"
                ),
                "{body}"
            );
            let reason = body["error"]["reasons"][0].as_str().unwrap();
            assert!(
                reason.starts_with(&format!("{}: Parse error at offset", schematic.display())),
                "{body}"
            );
            if tool == "add_schematic_component" {
                assert_eq!(body["outcome"]["status"], "failed", "{body}");
                assert_eq!(body["outcome"]["target"], json!(schematic), "{body}");
                assert_eq!(body["outcome"]["source"], "preflight", "{body}");
                assert_eq!(body["outcome"]["completed"], 0, "{body}");
                assert_eq!(body["outcome"]["failed"], 1, "{body}");
                assert_eq!(body["outcome"]["retry"]["scope"], "whole_request", "{body}");
            }
            assert_eq!(project_snapshot(dir.path()), before, "{tool}");
        }
    }

    #[tokio::test]
    async fn designator_preflight_blocks_batch_with_a_plain_diagnostic_without_writing() {
        if !in_isolated_home(
            "tools::templates::tests::designator_preflight_blocks_batch_with_a_plain_diagnostic_without_writing",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        let source = std::fs::read_to_string(&schematic).unwrap();
        // Instance validation finds the original scalar reference. The
        // designator scan requires the scalar in the first argument slot.
        let malformed = source.replacen("(reference \"R1\")", "(reference (unexpected) \"R1\")", 1);
        assert_ne!(malformed, source);
        std::fs::write(&schematic, malformed).unwrap();
        let before = project_snapshot(dir.path());
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let body = served_refusal(
            &handler,
            "batch_place_components",
            json!({"schematic": schematic, "components": [
                {"lib_id": "Device:R", "reference": "R100", "x": 101.6, "y": 25.4}
            ]}),
        )
        .await;
        assert_eq!(body["placed_count"], 0, "{body}");
        assert_eq!(body["outcome"]["status"], "failed", "{body}");
        assert_eq!(body["outcome"]["completed"], 0, "{body}");
        assert_eq!(body["outcome"]["failed"], 1, "{body}");
        assert_eq!(body["outcome"]["retry"]["scope"], "whole_request", "{body}");
        assert_eq!(body["failures"][0]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["failures"][0]["index"], 0, "{body}");
        let message = body["failures"][0]["message"].as_str().unwrap();
        assert!(
            message.starts_with("the schematic could not be read for its designators: symbol ")
                && message.ends_with(" has an instance path without a reference"),
            "{body}"
        );
        assert_eq!(body["errors"], json!([message]), "{body}");
        assert_eq!(project_snapshot(dir.path()), before);
    }

    #[tokio::test]
    async fn served_symbol_preparation_refusals_preserve_edit_boundaries() {
        if !in_isolated_home(
            "tools::templates::tests::served_symbol_preparation_refusals_preserve_edit_boundaries",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        // A registered but unreadable definition must not turn into a claim
        // that the library or the symbol is missing.
        let lib_id = "PreparationFixture:Part";
        std::fs::write(dir.path().join("broken.kicad_sym"), [0xff]).unwrap();
        std::fs::write(
            dir.path().join("sym-lib-table"),
            r#"(sym_lib_table (version 7) (lib (name "PreparationFixture") (type "KiCad") (uri "${KIPRJMOD}/broken.kicad_sym") (options "") (descr "")))"#,
        )
        .unwrap();
        let template_path = user_templates_dir().unwrap().join("one_resistor.json");
        let mut template: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&template_path).unwrap()).unwrap();
        template["components"]
            .as_array_mut()
            .unwrap()
            .push(json!({"lib_id": lib_id, "ref_prefix": "U"}));
        std::fs::write(&template_path, serde_json::to_vec(&template).unwrap()).unwrap();

        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let before = project_snapshot(dir.path());
        let power = "CopperpourUnresolvedPreparationTest";
        let power_id = format!("power:{power}");
        for (operation, mut args, requested_id) in [
            (
                "add_schematic_component",
                json!({"lib_id": lib_id, "reference": "U100",
                "x": 101.6, "y": 25.4}),
                lib_id,
            ),
            (
                "replace_component",
                json!({"reference": "R1", "new_lib_id": lib_id, "unit": 2}),
                lib_id,
            ),
            (
                "apply_template",
                json!({"template_id": "test_one_resistor", "ref_start": 100}),
                lib_id,
            ),
            (
                "add_power_symbol",
                json!({"power_net": power, "x": 101.6, "y": 25.4}),
                &power_id,
            ),
            (
                "batch_add_power_symbol",
                json!({"power_net": power, "pins": [
                    {"reference": "R1", "pin_number": "1"}
                ]}),
                &power_id,
            ),
        ] {
            args["schematic"] = json!(schematic);
            let body = served_refusal(&handler, operation, args).await;
            let message = body["message"].as_str().unwrap();
            assert!(
                message.starts_with(&format!(
                    "Could not resolve or prepare library symbol '{requested_id}'"
                )),
                "{body}"
            );
            assert_eq!(
                body["error"],
                json!({
                    "kind": "plan_blocked", "operation": operation, "reasons": [message]
                }),
                "{body}"
            );
            if operation == "add_schematic_component" {
                assert_eq!(body["outcome"]["status"], "failed", "{body}");
                assert_eq!(body["outcome"]["source"], "preflight", "{body}");
                assert_eq!(body["outcome"]["completed"], 0, "{body}");
                assert_eq!(body["outcome"]["retry"]["scope"], "whole_request", "{body}");
            } else {
                assert!(body.get("outcome").is_none(), "{body}");
            }
            assert_eq!(project_snapshot(dir.path()), before, "{operation}");
        }

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "batch_place_components", "arguments": {
                    "schematic": schematic, "components": [
                        {"lib_id": lib_id, "reference": "U100", "x": 101.6, "y": 25.4},
                        {"lib_id": "Device:R", "reference": "R100", "x": 127.0, "y": 25.4}
                    ]
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(response["isError"], false, "{response}");
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["outcome"]["status"], "partial", "{body}");
        assert_eq!(body["outcome"]["completed"], 1, "{body}");
        assert_eq!(body["outcome"]["failed"], 1, "{body}");
        assert_eq!(
            body["outcome"]["retry"]["item_indexes"],
            json!([0]),
            "{body}"
        );
        let message = "Could not resolve or prepare library symbol 'PreparationFixture:Part' from library 'PreparationFixture'.";
        assert_eq!(body["errors"], json!([message]), "{body}");
        assert_eq!(
            body["failures"],
            json!([{
                "index": 0, "lib_id": lib_id, "reference": "U100",
                "kind": "plan_blocked", "message": message
            }]),
            "{body}"
        );
        let saved = copperpour_schematic_editor::Schematic::load(&schematic).unwrap();
        assert!(saved.symbols.by_reference("R100").is_some());
        assert!(saved.symbols.by_reference("U100").is_none());
    }

    #[tokio::test]
    async fn served_template_refuses_unknown_id_without_writing() {
        if !in_isolated_home(
            "tools::templates::tests::served_template_refuses_unknown_id_without_writing",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        let before = project_snapshot(dir.path());
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let missing_id = "unknown_template";
        for (name, arguments) in [
            ("get_template", json!({"template_id": missing_id})),
            (
                "apply_template",
                json!({"template_id": missing_id, "schematic": schematic}),
            ),
        ] {
            let body = served_refusal(&handler, name, arguments).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{name}: {body}");
            assert_eq!(body["error"]["field"], "template_id", "{name}: {body}");
            let reason = body["error"]["reason"].as_str().unwrap();
            assert!(
                reason.contains(missing_id) && reason.contains("search_templates"),
                "{body}"
            );
        }
        assert_eq!(project_snapshot(dir.path()), before);
    }

    #[tokio::test]
    async fn served_template_reports_initial_load_failures_without_writing() {
        if !in_isolated_home(
            "tools::templates::tests::served_template_reports_initial_load_failures_without_writing",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let source = std::fs::read_to_string(&schematic).unwrap();
        let parse_failure = source.trim_end().strip_suffix(')').unwrap().as_bytes();
        let board_bytes = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-sexp/tests/fixtures/ecc83-pp.kicad_pcb"),
        )
        .unwrap();
        let root = schematic.parent().unwrap();
        let missing = root.join("missing.kicad_sch");
        let missing_parent = root.join("missing-directory/nested.kicad_sch");
        let unreadable = root.join("directory.kicad_sch");
        std::fs::create_dir(&unreadable).unwrap();
        let call = |path: &Path| {
            served_refusal(
                &handler,
                "apply_template",
                json!({"template_id": "test_one_resistor", "schematic": path}),
            )
        };
        for path in [&missing, &missing_parent] {
            let before = project_snapshot(dir.path());
            let body = call(path).await;
            assert_file_not_found(&body, path);
            assert_eq!(project_snapshot(dir.path()), before);
        }

        let before = project_snapshot(dir.path());
        let dir_body = call(&unreadable).await;
        assert_eq!(dir_body["error"]["kind"], "invalid_argument", "{dir_body}");
        assert_eq!(dir_body["error"]["field"], "schematic", "{dir_body}");
        assert!(
            dir_body["message"]
                .as_str()
                .unwrap_or_default()
                .contains(&unreadable.display().to_string()),
            "{dir_body}"
        );
        assert_eq!(project_snapshot(dir.path()), before);

        #[cfg(unix)]
        {
            let path = schematic.join(".");
            let before = project_snapshot(dir.path());
            let body = call(&path).await;
            assert_eq!(body["error"]["kind"], "handler_error", "{body}");
            assert_eq!(project_snapshot(dir.path()), before);
        }

        for damaged in [
            parse_failure,
            b"\xff".as_slice(),
            b"".as_slice(),
            &board_bytes,
        ] {
            std::fs::write(&schematic, damaged).unwrap();
            let before = project_snapshot(dir.path());
            let body = call(&schematic).await;
            assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
            assert_eq!(
                body["error"]["path"],
                copperpour_sexp::paths::display_path(&schematic),
                "{body}"
            );
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty()),
                "{body}"
            );
            assert_eq!(project_snapshot(dir.path()), before);
        }
    }

    fn assert_file_not_found(body: &serde_json::Value, path: &Path) {
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(
            body["error"]["path"],
            copperpour_sexp::paths::display_path(path),
            "{body}"
        );
        assert_eq!(
            body["error"]["absolute_path"],
            copperpour_sexp::paths::display_path(path),
            "{body}"
        );
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Schematic not found"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn served_template_reports_lock_failure_for_a_readable_schematic() {
        if !in_isolated_home(
            "tools::templates::tests::served_template_reports_lock_failure_for_a_readable_schematic",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        let state = PathBuf::from(std::env::var_os("COPPERPOUR_STATE_DIR").unwrap());
        copperpour_schematic_editor::Schematic::load(&schematic).unwrap();
        let locks = state.join("locks");
        let lock = {
            let mut entries = std::fs::read_dir(&locks).unwrap();
            let lock = entries.next().unwrap().unwrap().path();
            assert!(entries.next().is_none());
            lock
        };
        std::fs::remove_file(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let before = project_snapshot(dir.path());
        let body = served_refusal(
            &handler,
            "apply_template",
            json!({"template_id": "test_one_resistor", "schematic": schematic}),
        )
        .await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(project_snapshot(dir.path()), before);

        std::fs::remove_dir(lock).unwrap();
        std::fs::remove_dir(&locks).unwrap();
        std::fs::write(&locks, "not a directory").unwrap();
        let before = project_snapshot(dir.path());
        let body = served_refusal(
            &handler,
            "apply_template",
            json!({"template_id": "test_one_resistor", "schematic": schematic}),
        )
        .await;
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(body["error"]["paths"], json!([locks]), "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("COPPERPOUR_STATE_DIR"),
            "{body}"
        );
        assert_eq!(project_snapshot(dir.path()), before);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn served_template_reports_permission_denied_without_writing() {
        use copperpour_schematic_editor::Error as SchematicError;
        use std::io::ErrorKind;
        use std::os::unix::fs::PermissionsExt;

        if !in_isolated_home(
            "tools::templates::tests::served_template_reports_permission_denied_without_writing",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        let before = project_snapshot(dir.path());
        let original_mode = schematic.metadata().unwrap().permissions().mode();
        std::fs::set_permissions(&schematic, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&schematic).is_ok() {
            std::fs::set_permissions(&schematic, std::fs::Permissions::from_mode(original_mode))
                .unwrap();
            eprintln!(
                "permission denial unavailable to this user; directory refusal is tested separately"
            );
            return;
        }
        let load_error = copperpour_schematic_editor::Schematic::load(&schematic)
            .expect_err("expected schematic load to refuse chmod 000 file");
        assert!(
            matches!(&load_error, SchematicError::Io(error) if error.kind() == ErrorKind::PermissionDenied),
            "{load_error}"
        );
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let body = served_refusal(
            &handler,
            "apply_template",
            json!({"template_id": "test_one_resistor", "schematic": schematic}),
        )
        .await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(body["error"]["path"], json!(schematic));
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("read permissions")
        );
        assert_eq!(
            schematic.metadata().unwrap().permissions().mode() & 0o777,
            0
        );
        std::fs::set_permissions(&schematic, std::fs::Permissions::from_mode(original_mode))
            .unwrap();
        assert_eq!(project_snapshot(dir.path()), before);
    }

    /// KiCad 10.0.8-resaved output of the installed server's I2C template.
    /// See tests/fixtures/template_wiring_kicad10.README.md for the oracle.
    fn wiring_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        std::fs::create_dir_all(user_templates_dir().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("pullups.kicad_sch");
        for (source, destination) in [
            ("template_wiring_kicad10.kicad_sch", "pullups.kicad_sch"),
            ("template_wiring_kicad10.kicad_pro", "pullups.kicad_pro"),
        ] {
            std::fs::copy(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../copperpour-core/tests/fixtures")
                    .join(source),
                dir.path().join(destination),
            )
            .unwrap();
        }
        (dir, schematic)
    }

    #[cfg(unix)]
    thread_local! {
        static DENY_NET_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[cfg(unix)]
    pub(super) fn deny_net_read(path: &std::path::Path) -> Option<std::fs::Permissions> {
        use std::os::unix::fs::PermissionsExt;
        DENY_NET_READ.replace(false).then(|| {
            let mode = path.metadata().unwrap().permissions();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
            mode
        })
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn apply_template_reports_a_denied_net_read_after_placement() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reports_a_denied_net_read_after_placement",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        DENY_NET_READ.set(true);
        let mode = deny_net_read(&schematic).unwrap();
        if std::fs::File::open(&schematic).is_ok() {
            return; // Privileged users can still read mode 000.
        }
        std::fs::set_permissions(&schematic, mode).unwrap();
        std::fs::write(user_templates_dir().unwrap().join("denied.json"), json!({
            "id":"test_denied", "components":[{"ref_prefix":"R", "lib_id":"Device:R", "value":"1k"}],
            "connections":[{"from":"R1.1","to_net":"INPUT"}]
        }).to_string()).unwrap();
        DENY_NET_READ.set(true);
        let result = handle_apply_template(&json!({"schematic":schematic, "template_id":"test_denied", "position_x":180.34, "position_y":101.6}), &test_ctx()).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert_eq!(body["components_placed"][0]["reference"], "R3");
        let failed = &body["connections_unresolved"][0];
        assert_eq!(failed["net"], "INPUT", "{body}");
        let reason: serde_json::Value =
            serde_json::from_str(failed["reason"].as_str().unwrap()).unwrap();
        assert_eq!(reason["error"]["kind"], "file_not_found");
        assert_eq!(body["connections_made"][0]["pins"], json!([]));
        assert_eq!(
            body["connections_made"][0]["not_connected"],
            json!(["R3.1"])
        );
    }

    #[tokio::test]
    async fn apply_template_leaves_malformed_or_unsupported_routes_unresolved() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_leaves_malformed_or_unsupported_routes_unresolved",
        ) {
            return;
        }
        for invalid in [
            json!({"from":"R1.1","to":"R1.2","via":"R2"}),
            json!({"from":"R1.1","to_net":"BAD","via":123}),
            json!({"from":"R1.1","to":"R1.2","to_net":"BAD"}),
            json!({"from":"R1.1","to_net":" "}),
            json!({"from":" ","to":"R1.1"}),
            json!({"to":"R1.1"}),
            json!({"from":"R1.1","to":"R1.2","to_net":"BAD","via":"R1"}),
            json!({"from":"R1.1","to":123,"to_net":"BAD"}),
            json!({"from":"R1.1","to_net":123,"to":"R1.2"}),
            json!({"from":"R1.1","to_net":"BAD","via":""}),
            json!({"from":"CTRL","to":"R1.1","via":"R1"}),
        ] {
            let (_dir, schematic) = wiring_fixture();
            std::fs::write(user_templates_dir().unwrap().join("invalid_routes.json"), serde_json::to_vec(&json!({"id":"test_invalid_routes","components":[{"ref_prefix":"R","lib_id":"Device:R","value":"1k"}],"connections":[invalid,{"from":"R1.2","to_net":"GOOD","notes":"unrelated metadata is allowed"}]})).unwrap()).unwrap();
            let result = handle_apply_template(&json!({"schematic":schematic,"template_id":"test_invalid_routes","position_x":180.34,"position_y":101.6}), &test_ctx()).await.unwrap();
            assert!(!result.is_error, "{invalid}: {result:?}");
            let body: serde_json::Value =
                serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
            assert_eq!(
                body["connections_unresolved"].as_array().unwrap().len(),
                1,
                "{invalid}: {body}"
            );
            assert_eq!(body["connections_unresolved"][0]["connection"], invalid);
            assert_eq!(
                body["unconnected_pins"],
                json!(["R3.1"]),
                "{invalid}: {body}"
            );
            assert_eq!(
                body["connections_made"].as_array().unwrap().len(),
                1,
                "{invalid}: {body}"
            );
            assert_eq!(body["connections_made"][0]["net"], "GOOD");
            assert_eq!(body["connections_made"][0]["pins"], json!(["R3.2"]));
            let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
            let labels = copperpour_sexp::schematic::extract_all_net_labels(&tree);
            let wires = copperpour_sexp::schematic::extract_wires(&tree);
            assert_eq!(labels.len(), 1, "{invalid}");
            assert_eq!(labels[0].net, "GOOD");
            assert_eq!(
                wires.len(),
                1,
                "only the valid entry may add a wire: {invalid}"
            );
            let mut graph = crate::tools::sch_connectivity::net_graph_for(&tree, &wires, &labels);
            let pins = crate::tools::PlacedPins::new(&tree);
            let (x, y) = pins
                .resolve("R3", "1")
                .unwrap_or_else(|_| panic!("missing pin"))
                .endpoint();
            assert_eq!(
                graph.net_at(x, y),
                None,
                "invalid routing must not short the resistor: {invalid}"
            );
        }
    }

    #[tokio::test]
    async fn apply_template_keeps_distinct_numbers_with_the_same_pin_name_separate() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_keeps_distinct_numbers_with_the_same_pin_name_separate",
        ) {
            return;
        }
        std::fs::create_dir_all(user_templates_dir().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_ctx();
        let created = call_registered(
            crate::tools::project::tools(),
            "create_project",
            json!({"path":dir.path(),"name":"power_rows_kicad10"}),
            ctx.clone(),
        )
        .await;
        assert!(!created.is_error, "{created:?}");
        let schematic = dir.path().join("power_rows_kicad10.kicad_sch");
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/power_rows_kicad10.kicad_sch"),
            &schematic,
        )
        .unwrap();
        // KiCad's fixture oracle: distinct VDD pins 24/36 are at different points.
        std::fs::write(
            user_templates_dir().unwrap().join("repeated_names.json"),
            serde_json::to_vec(&json!({"id":"test_repeated_names","components":[
            {"ref_prefix":"U","lib_id":"MCU_ST_STM32F1:STM32F103C8Tx","value":"STM32F103C8Tx"},
            {"ref_prefix":"R","lib_id":"Device:R","value":"1k","quantity":2}
        ],"connections":[{"from":"U.24","to":"R1.1"},{"from":"U.36","to":"R2.1"}]}))
            .unwrap(),
        )
        .unwrap();
        let result = handle_apply_template(&json!({"schematic":schematic,"template_id":"test_repeated_names","position_x":230.0,"position_y":76.2}), &ctx).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert_eq!(body["connections_unresolved"], json!([]), "{body}");
        assert_eq!(body["connections_made"][0]["net"], "U9_24");
        assert_eq!(body["connections_made"][1]["net"], "U9_36");
        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let labels = copperpour_sexp::schematic::extract_all_net_labels(&tree);
        let mut graph = crate::tools::sch_connectivity::net_graph_for(
            &tree,
            &copperpour_sexp::schematic::extract_wires(&tree),
            &labels,
        );
        let pins = crate::tools::PlacedPins::new(&tree);
        let a = pins
            .resolve("U9", "24")
            .unwrap_or_else(|_| panic!("missing VDD 24"))
            .endpoint();
        let b = pins
            .resolve("U9", "36")
            .unwrap_or_else(|_| panic!("missing VDD 36"))
            .endpoint();
        assert_ne!(
            graph.root_at(a.0, a.1),
            graph.root_at(b.0, b.1),
            "a repeated library name must not invent a connection"
        );
    }

    #[tokio::test]
    async fn apply_template_merges_shared_pin_chains_and_an_explicit_net() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_merges_shared_pin_chains_and_an_explicit_net",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let (_, before) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let original: Vec<_> = before.find_all("symbol").into_iter().cloned().collect();
        let mut template = json!({"id":"test_shared_chain", "components":[{"ref_prefix":"R", "lib_id":"Device:R", "value":"1k", "quantity":3}], "connections":[
            {"from":"R1.1", "to":"R2.1"},
            {"from":"R2.1", "to":"R3.1"},
            {"from":"R1.2", "to_net":"GND"},
            {"from":"R2.2", "to_net":"GND"},
            {"from":"R3.2", "to_net":"GND"}
        ]});
        // The same constraints must work with either an internal or an explicitly named net.
        for (index, expected) in ["R3_1", "SENSE_BUS"].into_iter().enumerate() {
            if index == 1 {
                template["connections"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"from":"R3.1", "to_net":"SENSE"}));
            }
            std::fs::write(
                user_templates_dir().unwrap().join("shared_chain.json"),
                serde_json::to_vec(&template).unwrap(),
            )
            .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("pullups.kicad_sch");
            std::fs::copy(&schematic, &path).unwrap();
            std::fs::copy(
                schematic.with_extension("kicad_pro"),
                path.with_extension("kicad_pro"),
            )
            .unwrap();
            let result = handle_apply_template(&json!({"schematic":path, "template_id":"test_shared_chain", "position_x":180.34, "position_y":101.6, "net_mappings":{"SENSE":"SENSE_BUS"}}), &test_ctx()).await.unwrap();
            assert!(!result.is_error, "{result:?}");
            let body: serde_json::Value =
                serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
            assert_eq!(body["connections_unresolved"], json!([]), "{body}");
            assert_eq!(body["unconnected_pins"], json!([]), "{body}");
            assert_eq!(body["connections_made"][0]["net"], expected);
            assert_eq!(body["connections_made"][1]["net"], expected);
            verify_template_wiring(
                &path,
                &std::collections::HashMap::from([
                    (("R3".into(), "1".into()), expected.into()),
                    (("R4".into(), "1".into()), expected.into()),
                    (("R5".into(), "1".into()), expected.into()),
                ]),
            )
            .unwrap();
            let (_, after) = copperpour_sexp::schematic::read_schematic(&path).unwrap();
            for symbol in &original {
                assert!(
                    after.find_all("symbol").contains(&symbol),
                    "existing R1/R2 changed"
                );
            }
        }
    }

    #[tokio::test]
    async fn apply_template_reports_only_observed_existing_net_joins() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reports_only_observed_existing_net_joins",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let ctx = test_ctx();
        for (reference, net) in [("R1", "SDA"), ("R2", "R3_1")] {
            let result = call_registered(crate::tools::sch_batch::tools(), "batch_connect_to_net", json!({"schematic":schematic, "net":net, "pins":[{"reference":reference,"pin_number":"1"}]}), ctx.clone()).await;
            assert!(!result.is_error, "{result:?}");
        }
        std::fs::write(user_templates_dir().unwrap().join("observed_joins.json"), serde_json::to_vec(&json!({"id":"test_observed_joins", "components":[{"ref_prefix":"R","lib_id":"Device:R","value":"1k","quantity":2}], "connections":[
            {"from":"R1.1","to":"R2.1"},
            {"from":"Q.1","to_net":"SDA"}
        ]})).unwrap()).unwrap();
        let result = handle_apply_template(&json!({"schematic":schematic,"template_id":"test_observed_joins","position_x":180.34,"position_y":101.6}), &ctx).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert_eq!(
            body["joined_existing_nets"],
            json!(["R3_1"]),
            "SDA was never joined; the generated name was"
        );
        assert_eq!(body["connections_unresolved"].as_array().unwrap().len(), 1);
        verify_template_wiring(
            &schematic,
            &std::collections::HashMap::from([
                (("R3".into(), "1".into()), "R3_1".into()),
                (("R4".into(), "1".into()), "R3_1".into()),
            ]),
        )
        .unwrap();
    }

    #[test]
    fn template_endpoints_resolve_numbers_before_names_and_all_named_pins() {
        use std::collections::HashMap;
        let references = HashMap::from([("U".into(), "U7".into())]);
        let pins = HashMap::from([(
            "U7".into(),
            vec![
                ("1".into(), "VDD".into()),
                ("2".into(), "VDD".into()),
                ("3".into(), "1".into()),
            ],
        )]);
        assert_eq!(
            resolve_template_endpoint("U.1", &references, &pins).unwrap(),
            vec![("U7".into(), "1".into())]
        );
        assert_eq!(
            resolve_template_endpoint("U.VDD", &references, &pins).unwrap(),
            vec![("U7".into(), "1".into()), ("U7".into(), "2".into())]
        );
        for endpoint in ["SIGNAL", "Q.1", "U.ABSENT"] {
            assert!(resolve_template_endpoint(endpoint, &references, &pins).is_err());
        }
    }

    #[tokio::test]
    async fn apply_template_wires_via_and_pin_pairs_without_claiming_a_conflicting_net() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_wires_via_and_pin_pairs_without_claiming_a_conflicting_net",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        std::fs::write(user_templates_dir().unwrap().join("chain.json"), serde_json::to_vec(&json!({
            "id":"test_chain", "components":[{"ref_prefix":"R", "lib_id":"Device:R", "value":"1k", "quantity":3}],
            "connections":[
                {"from":"GPIO", "to":"R1.1"},
                {"from":"R1.2", "to":"R2.1"},
                {"from":"R2.2", "via":"R3", "to_net":"GND"},
                {"from":"R1.1", "to_net":"WRONG"}
            ]
        })).unwrap()).unwrap();
        let result = handle_apply_template(&json!({"schematic":schematic, "template_id":"test_chain", "position_x":180.34, "position_y":101.6, "net_mappings":{"GPIO":"INPUT"}}), &test_ctx()).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert_eq!(body["unconnected_pins"], json!([]), "{body}");
        assert_eq!(
            body["connections_unresolved"].as_array().unwrap().len(),
            1,
            "{body}"
        );
        assert!(
            body["connections_unresolved"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("requested by both net 'INPUT' and net 'WRONG'"),
            "{body}"
        );
        let made = body["connections_made"].as_array().unwrap();
        assert_eq!(made[0]["net"], "INPUT");
        assert_eq!(made[0]["pins"], json!(["R3.1"]));
        assert_eq!(made[1]["pins"], json!(["R3.2", "R4.1"]));
        assert_eq!(made[2]["pins"], json!(["R4.2", "R5.1"]));
        assert_eq!(made[3]["pins"], json!(["R5.2"]));
        assert_eq!(
            made[4]["pins"],
            json!([]),
            "a pin on INPUT must not be reported on WRONG"
        );
        assert_eq!(made[4]["not_connected"], json!(["R3.1"]));
        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let labels = copperpour_sexp::schematic::extract_all_net_labels(&tree);
        assert!(!labels.iter().any(|label| label.net == "WRONG"));
        // Reject both a nonexistent label and an existing label on another net.
        for net in ["WRONG", "GND"] {
            let wrong = std::collections::HashMap::from([(("R3".into(), "1".into()), net.into())]);
            assert!(verify_template_wiring(&schematic, &wrong).is_err(), "{net}");
        }
    }

    #[tokio::test]
    async fn apply_template_reports_implicit_existing_net_joins() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reports_implicit_existing_net_joins",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let ctx = test_ctx();
        let connected = call_registered(crate::tools::sch_batch::tools(), "batch_connect_to_net",
            json!({"schematic":schematic, "net":"SDA", "pins":[{"reference":"R1", "pin_number":"1"}], "stub_length":2.54}), ctx.clone()).await;
        assert!(!connected.is_error, "{connected:?}");
        // A global alias wins KiCad's reported name without changing net identity.
        let alias = call_registered(crate::tools::sch_batch::tools(), "batch_connect_to_net",
            json!({"schematic":schematic, "net":"BUS", "pins":[{"reference":"R1", "pin_number":"1"}], "label_type":"global_label"}), ctx.clone()).await;
        assert!(!alias.is_error, "{alias:?}");
        verify_template_wiring(
            &schematic,
            &std::collections::HashMap::from([(("R1".into(), "1".into()), "SDA".into())]),
        )
        .unwrap();
        let result = handle_apply_template(&json!({"schematic":schematic, "template_id":"i2c_pullups", "position_x":180.34, "position_y":101.6}), &ctx).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert_eq!(body["joined_existing_nets"], json!(["SDA"]));
        assert_eq!(body["connections_unresolved"], json!([]));
        assert_eq!(body["unconnected_pins"], json!([]));
        assert!(body["connections_to_wire"].is_array());
        assert!(body["next_steps"].is_string());
        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let labels = copperpour_sexp::schematic::extract_all_net_labels(&tree);
        let mut graph = crate::tools::sch_connectivity::net_graph_for(
            &tree,
            &copperpour_sexp::schematic::extract_wires(&tree),
            &labels,
        );
        let pins = crate::tools::PlacedPins::new(&tree);
        let mut root = |reference: &str, number: &str| {
            let (x, y) = pins
                .resolve(reference, number)
                .unwrap_or_else(|_| panic!("missing pin"))
                .endpoint();
            graph.root_at(x, y)
        };
        assert_eq!(root("R1", "1"), root("R3", "1"));
        assert_ne!(root("R1", "2"), root("R3", "1"));
        let mapped = handle_apply_template(&json!({"schematic":schematic, "template_id":"i2c_pullups", "position_x":230.0, "position_y":101.6, "net_mappings":{"SDA":"SDA", "SCL":"SCL", "VCC_3V3":"VCC_3V3"}}), &ctx).await.unwrap();
        assert!(!mapped.is_error, "{mapped:?}");
        let mapped: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&mapped)).unwrap();
        assert_eq!(
            mapped["joined_existing_nets"],
            json!([]),
            "explicit mappings already acknowledge the joins"
        );
    }

    #[tokio::test]
    async fn apply_template_refuses_malformed_net_mappings_before_placing() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_refuses_malformed_net_mappings_before_placing",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let before = std::fs::read(&schematic).unwrap();
        for mappings in [json!(false), json!({"SDA":123}), json!({"SDA":" "})] {
            let result = handle_apply_template(&json!({"schematic":schematic, "template_id":"i2c_pullups", "net_mappings":mappings}), &test_ctx()).await.unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
            assert!(result.is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument");
            assert_eq!(body["error"]["field"], "net_mappings");
            assert_eq!(std::fs::read(&schematic).unwrap(), before);
        }
    }

    /// The map is executed, not handed back (#89): each entry that names a
    /// pin is wired to its (mapped) net, an entry naming no pin is reported
    /// with why, and pins no entry reaches are listed as still unconnected.
    #[tokio::test]
    async fn apply_template_wires_its_connection_map() {
        // Copperpour's fixture writes templates to user_templates_dir(), so
        // the test runs in a child with its own HOME, as the other fixture
        // tests do. Without that, the merged test wrote into the developer's
        // real ~/.copperpour/templates (found by step 6 review 1).
        if !in_isolated_home("tools::templates::tests::apply_template_wires_its_connection_map") {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let template_dir = user_templates_dir().unwrap();
        std::fs::write(
            template_dir.join("pullups.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_pullups",
                "name": "Pull-ups",
                "description": "Wiring fixture",
                "category": "test",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k", "quantity": 3}
                ],
                "connections": [
                    {"from": "R1.1", "to_net": "SDA"},
                    {"from": "R1.2", "to_net": "VCC_3V3"},
                    {"from": "R2.1", "to_net": "SCL"},
                    {"from": "R2.2", "to_net": "VCC_3V3"},
                    {"from": "R3.9", "to_net": "X"},
                    {"from": "Q.1", "to_net": "Y"}
                ],
                "design_notes": "test"
            }))
            .unwrap(),
        )
        .unwrap();
        let ctx = test_ctx();

        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 89, "method": "tools/call",
                "params": {"name": "apply_template", "arguments": {
                    "schematic": schematic.display().to_string(),
                    "template_id": "test_pullups",
                    "position_x": 180.34,
                    "position_y": 101.6,
                    "net_mappings": {"SDA": "I2C_SDA", "VCC_3V3": "+3V3"}
                }}
            }))
            .await
            .unwrap();
        let applied: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
        assert!(!applied.is_error, "{applied:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &applied.content[0] else {
            panic!("expected text")
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();

        // The fixture already holds R1 and R2, so the template's R1..R3 are R3..R5.
        let made: Vec<(String, Vec<String>)> = body["connections_made"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["net"].as_str().unwrap().to_string(),
                    serde_json::from_value(m["pins"].clone()).unwrap(),
                )
            })
            .collect();
        let expected: Vec<(String, Vec<String>)> = vec![
            ("I2C_SDA".into(), vec!["R3.1".into()]),
            ("+3V3".into(), vec!["R3.2".into()]),
            ("SCL".into(), vec!["R4.1".into()]),
            ("+3V3".into(), vec!["R4.2".into()]),
        ];
        assert_eq!(made, expected, "{body}");
        let reasons: Vec<&str> = body["connections_unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["reason"].as_str().unwrap())
            .collect();
        assert_eq!(
            reasons,
            [
                "R5 has no pin numbered or named '9'",
                "the template has no part 'Q'"
            ],
            "{body}"
        );
        assert_eq!(body["unconnected_pins"], json!(["R5.1", "R5.2"]), "{body}");
        assert!(body["next_steps"].is_string(), "{body}");

        // The written file says the same: each pin is on its net.
        for (reference, pin, net) in [
            ("R3", "1", "I2C_SDA"),
            ("R3", "2", "+3V3"),
            ("R4", "1", "SCL"),
            ("R4", "2", "+3V3"),
        ] {
            let result = call_registered(
                crate::tools::sch_analysis::tools(),
                "get_pin_net_name",
                json!({
                    "schematic": schematic.display().to_string(),
                    "reference": reference,
                    "pin_number": pin
                }),
                ctx.clone(),
            )
            .await;
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("expected text")
            };
            let pin_net: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(pin_net["net"], net, "{reference}.{pin}: {pin_net}");
        }
        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let libraries = tree.find("lib_symbols").unwrap().find_all("symbol");
        let mut bottom: Option<f64> = None;
        for instance in copperpour_sexp::schematic::extract_symbol_instances(&tree)
            .iter()
            .filter(|instance| ["R3", "R4", "R5"].contains(&instance.reference.as_str()))
        {
            let symbol = copperpour_sexp::schematic::find_lib_symbol(&libraries, instance).unwrap();
            let reported = body["components_placed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|placed| placed["reference"].as_str() == Some(instance.reference.as_str()))
                .unwrap();
            assert_eq!(reported["x"].as_f64(), Some(instance.x));
            assert_eq!(reported["y"].as_f64(), Some(instance.y));
            let bounds =
                copperpour_sexp::schematic::symbol_bounds_for_instance(symbol, instance).unwrap();
            if let Some(previous) = bottom {
                assert!(
                    bounds.min_y - previous >= 10.16 - 1e-6,
                    "room for stubs below the previous symbol"
                );
            }
            bottom = Some(bounds.max_y);
        }
    }

    #[tokio::test]
    async fn apply_template_spaces_parts_by_their_placed_body_style() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_spaces_parts_by_their_placed_body_style",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let template = json!({"id": "test_pair", "connections": [], "components": [
            {"ref_prefix": "R", "lib_id": "Device:R", "value": "1k", "quantity": 2}
        ]});
        std::fs::write(
            user_templates_dir().unwrap().join("pair.json"),
            template.to_string(),
        )
        .unwrap();
        let stock = std::fs::read_to_string(&schematic).unwrap();
        let styled = copperpour_tool_api::test_support::with_unplaced_body_style(&stock);
        let args = json!({"schematic": schematic, "template_id": "test_pair",
            "position_x": 180.34, "position_y": 101.6});
        let mut placed = Vec::new();
        for sheet in [stock, styled] {
            std::fs::write(&schematic, sheet).unwrap();
            let result = handle_apply_template(&args, &test_ctx()).await.unwrap();
            let body = copperpour_tool_api::test_support::ok_json(&result);
            placed.push(body["components_placed"].clone());
        }
        assert_eq!(placed[1], placed[0]);
    }

    #[tokio::test]
    async fn apply_template_uses_project_identity_and_leaves_batch_writes_usable() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_uses_project_identity_and_leaves_batch_writes_usable",
        ) {
            return;
        }
        let (_dir, schematic) = template_fixture();
        let ctx = test_ctx();

        let applied = call_registered(
            tools(),
            "apply_template",
            json!({
                "schematic": schematic.display().to_string(),
                "template_id": "test_one_resistor",
                "position_x": 180.0,
                "position_y": 100.0
            }),
            ctx.clone(),
        )
        .await;
        assert!(!applied.is_error, "{applied:?}");

        let saved = copperpour_schematic_editor::Schematic::load(&schematic).unwrap();
        let placed = saved
            .symbols
            .as_slice()
            .iter()
            .find(|symbol| symbol.position().0 > 175.0)
            .expect("template-created symbol");
        let instances = placed.instances();
        assert_eq!(instances.len(), 1, "{instances:?}");
        assert_eq!(instances[0].project.as_deref(), Some("derived_lib_name"));
        assert_eq!(
            instances[0].path.as_deref(),
            Some("/11111111-1111-4111-8111-111111111111")
        );
        assert_eq!(instances[0].reference.as_deref(), Some("R3"));
        assert_eq!(instances[0].unit, Some(1));
        let source = std::fs::read_to_string(&schematic).unwrap();
        assert!(!source.contains("(project \"\""), "{source}");

        // Exercise the registered batch tool after the template mutation. The
        // original defect made this exact next call fail stale_target.
        let batch = call_registered(
            crate::tools::sch_batch::tools(),
            "batch_place_components",
            json!({
                "schematic": schematic.display().to_string(),
                "components": [{
                    "lib_id": "Device:R", "reference": "R99",
                    "x": 190.0, "y": 100.0
                }]
            }),
            ctx,
        )
        .await;
        assert!(!batch.is_error, "{batch:?}");
        assert!(
            copperpour_schematic_editor::Schematic::load(&schematic)
                .unwrap()
                .symbols
                .by_reference("R99")
                .is_some()
        );
    }

    #[tokio::test]
    async fn apply_template_records_a_part_for_every_project_sharing_the_sheet() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_records_a_part_for_every_project_sharing_the_sheet",
        ) {
            return;
        }
        let (dir, _) = template_fixture();
        let schematic = copperpour_tool_api::test_support::shared_sheet_project(
            &dir.path().join("two_projects"),
        );
        // The fixture folder's own project would be a third candidate.
        std::fs::remove_file(dir.path().join("derived_lib_name.kicad_pro")).unwrap();
        let applied = call_registered(
            tools(),
            "apply_template",
            json!({
                "schematic": schematic.display().to_string(),
                "template_id": "test_one_resistor",
                "position_x": 180.0,
                "position_y": 100.0
            }),
            test_ctx(),
        )
        .await;
        assert!(!applied.is_error, "{applied:?}");
        let saved = copperpour_schematic_editor::Schematic::load(&schematic).unwrap();
        let placed = saved
            .symbols
            .by_reference("R3")
            .expect("template-created symbol");
        let mut projects: Vec<_> = placed
            .instances()
            .into_iter()
            .map(|instance| (instance.project.unwrap(), instance.reference.unwrap()))
            .collect();
        projects.sort();
        assert_eq!(
            projects,
            [("alpha".into(), "R3".into()), ("beta".into(), "R3".into())]
        );
    }

    #[tokio::test]
    async fn apply_template_refuses_malformed_instance_metadata_without_writing() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_refuses_malformed_instance_metadata_without_writing",
        ) {
            return;
        }
        let (_dir, schematic) = template_fixture();
        let malformed = std::fs::read_to_string(&schematic).unwrap().replacen(
            "(project \"derived_lib_name\"",
            "(project \"\"",
            1,
        );
        assert_ne!(
            malformed,
            std::fs::read_to_string(&schematic).unwrap(),
            "fixture must contain an instance project to corrupt"
        );
        std::fs::write(&schematic, &malformed).unwrap();
        let before = std::fs::read(&schematic).unwrap();

        let refused = call_registered(
            tools(),
            "apply_template",
            json!({
                "schematic": schematic.display().to_string(),
                "template_id": "test_one_resistor"
            }),
            test_ctx(),
        )
        .await;
        assert!(refused.is_error, "{refused:?}");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&refused).as_deref(),
            Some("stale_target")
        );
        assert_eq!(std::fs::read(&schematic).unwrap(), before);
    }

    /// KiCad's editor lock refuses the template before anything is written,
    /// so the caller hears `conflict`, not an uncertain outcome (#427).
    #[tokio::test]
    async fn apply_template_refuses_a_locked_schematic_without_writing() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_refuses_a_locked_schematic_without_writing",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        let lock =
            crate::test_support::resolved_dir(dir.path()).join("~derived_lib_name.kicad_sch.lck");
        std::fs::write(&lock, r#"{"hostname":"x","username":"y"}"#).unwrap();
        let before = std::fs::read(&schematic).unwrap();

        let refused = call_registered(
            tools(),
            "apply_template",
            json!({
                "schematic": schematic.display().to_string(),
                "template_id": "test_one_resistor"
            }),
            test_ctx(),
        )
        .await;
        assert!(refused.is_error, "{refused:?}");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&refused).as_deref(),
            Some("conflict"),
            "{refused:?}"
        );
        let crate::mcp::protocol::ToolContent::Text { text } = &refused.content[0] else {
            panic!("expected text content: {refused:?}");
        };
        // The decoded message: JSON escapes a Windows path's backslashes.
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(&lock.display().to_string()), "{text}");
        assert!(message.contains("wrote nothing"), "{text}");
        assert_eq!(std::fs::read(&schematic).unwrap(), before);
        assert!(lock.exists(), "the lock is KiCad's to remove");
    }

    /// The fixture holds `R1`, so a `ref_start` of 1 would place a second one.
    #[tokio::test]
    async fn apply_template_refuses_a_ref_start_in_use_without_writing() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_refuses_a_ref_start_in_use_without_writing",
        ) {
            return;
        }
        let (_dir, schematic) = template_fixture();
        let before = std::fs::read(&schematic).unwrap();

        let refused = call_registered(
            tools(),
            "apply_template",
            json!({
                "schematic": schematic.display().to_string(),
                "template_id": "test_one_resistor",
                "ref_start": 1
            }),
            test_ctx(),
        )
        .await;
        let crate::mcp::protocol::ToolContent::Text { text } = &refused.content[0] else {
            panic!("expected text content: {refused:?}");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(refused.is_error, "{text}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{text}");
        assert_eq!(body["error"]["field"], "ref_start", "{text}");
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("'R1' is already placed"),
            "{text}"
        );
        assert_eq!(std::fs::read(&schematic).unwrap(), before);
    }

    /// The bundled templates are complete reference circuits (#89, #783):
    /// every symbol and map entry resolves on the installed KiCad library,
    /// every pin the circuit uses is wired, and from the default
    /// position the parts and labels fit a blank A4 sheet clear of its title
    /// block. Skips when no KiCad symbol library is installed.
    #[tokio::test]
    async fn builtin_templates_apply_complete_inside_an_a4_frame() {
        if !in_isolated_home(
            "tools::templates::tests::builtin_templates_apply_complete_inside_an_a4_frame",
        ) {
            return;
        }
        if crate::tools::find_kicad_library_dirs("symbols").is_empty() {
            // The E2E workflow installs KiCad and exports KICAD_CLI; a skip
            // there would mean the check never runs anywhere.
            assert!(
                std::env::var_os("KICAD_CLI").is_none(),
                "KICAD_CLI is set but no KiCad symbol library was found"
            );
            eprintln!("skipped: no installed KiCad symbol library");
            return;
        }
        let ctx = test_ctx();
        let mut problems = Vec::new();
        for template in builtin_templates() {
            let id = template["id"].as_str().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let created = call_registered(
                crate::tools::project::tools(),
                "create_project",
                json!({"path": dir.path(), "name": "a4"}),
                ctx.clone(),
            )
            .await;
            assert!(!created.is_error, "{created:?}");
            let schematic = dir.path().join("a4.kicad_sch");
            let result =
                handle_apply_template(&json!({"schematic": schematic, "template_id": id}), &ctx)
                    .await
                    .unwrap();
            let text = crate::tools::sch_batch::error_text(&result);
            if result.is_error {
                problems.push(format!("{id}: {text}"));
                continue;
            }
            let body: serde_json::Value = serde_json::from_str(&text).unwrap();
            for entry in body["connections_unresolved"].as_array().unwrap() {
                problems.push(format!("{id}: unresolved {entry}"));
            }
            // Only pins the circuit leaves open: USB-C SBU and shield and the
            // LDO's NC pin. The MCU and debug header have too many spare pins
            // to list, so their pins are not checked here.
            let open = |pin: &str| match id {
                "usb_c_5v_sink" => ["J1.A8", "J1.B8", "J1.SH"].contains(&pin),
                "ldo_3v3" => pin == "U1.4",
                "stm32_minimal" => pin.starts_with("U1.") || pin.starts_with("J1."),
                _ => false,
            };
            // The buck's switch node keeps its name from before C5 was mapped.
            for entry in body["connections_made"].as_array().unwrap() {
                let net = entry["net"].as_str().unwrap();
                if id == "buck_converter" && net.starts_with('C') {
                    problems.push(format!("{id}: switch node renamed {net}"));
                }
            }
            for pin in body["unconnected_pins"].as_array().unwrap() {
                let pin = pin.as_str().unwrap();
                if !open(pin) {
                    problems.push(format!("{id}: {pin} is not wired"));
                }
            }
            let fit = call_registered(
                copperpour_tools_schematic::tools::sch_readability::tools(),
                "check_schematic_page_fit",
                json!({"schematic": schematic}),
                ctx.clone(),
            )
            .await;
            let fit: serde_json::Value =
                serde_json::from_str(&crate::tools::sch_batch::error_text(&fit)).unwrap();
            if fit["fits"] != true {
                problems.push(format!("{id}: does not fit A4: {fit}"));
            }
        }
        assert!(
            problems.is_empty(),
            "bundled templates are incomplete:\n  {}",
            problems.join("\n  ")
        );
    }

    /// Twenty resistors from the default position overrun A4's frame as one
    /// column. They continue in columns to the right, shorter where a column
    /// reaches the title block, so the saved sheet fits (#89).
    #[tokio::test]
    async fn apply_template_wraps_columns_inside_the_frame_and_clear_of_the_title_block() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_wraps_columns_inside_the_frame_and_clear_of_the_title_block",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        write_many_resistors();
        let ctx = test_ctx();
        let result = handle_apply_template(
            &json!({"schematic": schematic, "template_id": "test_many_resistors"}),
            &ctx,
        )
        .await
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(!result.is_error, "{body}");
        assert_eq!(body["components_placed"].as_array().unwrap().len(), 20);
        assert!(body.get("drawing_area_unavailable").is_none(), "{body}");
        // Left of the title block, the first column runs below its top (y=166).
        let placed = body["components_placed"].as_array().unwrap();
        assert!(
            placed
                .iter()
                .any(|part| part["y"].as_f64().unwrap() > 166.0),
            "{body}"
        );
        // The description promises what this test and the refusal test show.
        let description = tools::<crate::tools::Standalone>()
            .into_iter()
            .find(|tool| tool.name == "apply_template")
            .unwrap()
            .description;
        for promise in [
            "new columns to the right",
            "refused as plan_blocked",
            "wires",
        ] {
            assert!(description.contains(promise), "{description}");
        }
        let fit = call_registered(
            copperpour_tools_schematic::tools::sch_readability::tools(),
            "check_schematic_page_fit",
            json!({"schematic": schematic}),
            ctx,
        )
        .await;
        let fit: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&fit)).unwrap();
        assert_eq!(fit["fits"], true, "{fit}");
    }

    #[tokio::test]
    async fn apply_template_reserves_room_for_generated_labels_and_visible_fields() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reserves_room_for_generated_labels_and_visible_fields",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let before = std::fs::read(&schematic).unwrap();
        std::fs::write(
            user_templates_dir().unwrap().join("joined_resistors.json"),
            serde_json::to_vec(&json!({
                "id": "test_joined_resistors",
                "components": [{"ref_prefix": "R", "lib_id": "Device:R", "quantity": 2}],
                "connections": [{"from": "R1.1", "to": "R2.1"}]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            user_templates_dir()
                .unwrap()
                .join("precision_resistor.json"),
            serde_json::to_vec(&json!({
                "id": "test_precision_resistor",
                "components": [{"ref_prefix": "R", "lib_id": "Device:R",
                    "value": "10k 0.1% 25ppm 0.125W thin-film AEC-Q200"}]
            }))
            .unwrap(),
        )
        .unwrap();
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        for (template, x, y, ref_start, expected) in [
            (
                "test_joined_resistors",
                267.97,
                100.33,
                1000000000,
                "R1000000000 (Device:R) would come too close to the frame's right edge",
            ),
            (
                "test_precision_resistor",
                100.33,
                29.21,
                100,
                "R100 (Device:R) would come too close to the frame's top edge",
            ),
        ] {
            let body = served_refusal(
                &handler,
                "apply_template",
                json!({"schematic": schematic, "template_id": template,
                    "position_x": x, "position_y": y, "ref_start": ref_start}),
            )
            .await;
            assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
            assert!(
                body["message"].as_str().unwrap().contains(expected),
                "{body}"
            );
            assert_eq!(std::fs::read(&schematic).unwrap(), before);
        }
    }

    /// On a page whose drawing area cannot be read, such as a `User` size,
    /// the parts stay in one unbounded column and the reply says why.
    #[tokio::test]
    async fn apply_template_discloses_an_unknown_drawing_area() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_discloses_an_unknown_drawing_area",
        ) {
            return;
        }
        let (_dir, schematic) = wiring_fixture();
        let source = std::fs::read_to_string(&schematic).unwrap();
        let user = source.replacen("(paper \"A4\")", "(paper \"User\" 297 210)", 1);
        assert_ne!(user, source);
        std::fs::write(&schematic, user).unwrap();
        write_many_resistors();
        let result = handle_apply_template(
            &json!({"schematic": schematic, "template_id": "test_many_resistors"}),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(!result.is_error, "{body}");
        assert_eq!(body["drawing_area_unavailable"], "unsupported_paper_size");
        let placed = body["components_placed"].as_array().unwrap();
        assert_eq!(placed.len(), 20);
        assert!(
            placed.iter().all(|part| part["x"] == placed[0]["x"]),
            "{body}"
        );
    }

    /// Run only inside [`in_isolated_home`], since it writes a user template.
    fn write_many_resistors() {
        std::fs::write(
            user_templates_dir().unwrap().join("many_resistors.json"),
            serde_json::to_vec(&json!({"id": "test_many_resistors", "components": [
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "1k", "quantity": 20}
            ], "connections": []}))
            .unwrap(),
        )
        .unwrap();
    }

    /// A project sym-lib-table with KiCad's stock `power:PWR_FLAG`, so the
    /// template tests do not depend on an installed KiCad library.
    fn install_power_flag_library(dir: &Path) {
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../copperpour-core/tests/fixtures/reference_prefix_kicad10/power.kicad_sym"
            ),
            dir.join("power.kicad_sym"),
        )
        .unwrap();
        std::fs::write(
            dir.join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"power\") (type \"KiCad\") (uri \"${KIPRJMOD}/power.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();
    }

    #[tokio::test]
    async fn a_power_flag_says_when_its_text_ratios_were_assumed() {
        if !in_isolated_home(
            "tools::templates::tests::a_power_flag_says_when_its_text_ratios_were_assumed",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        install_power_flag_library(dir.path());
        std::fs::write(schematic.with_extension("kicad_pro"), "{").unwrap();
        std::fs::write(
            user_templates_dir().unwrap().join("flag.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_flag",
                "name": "Flag",
                "description": "Power flag fixture",
                "category": "test",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k", "quantity": 1}
                ],
                "connections": [{"from": "R1.1", "to_net": "VCC_3V3"}],
                "pwr_flags": ["VCC_3V3"],
                "design_notes": "test"
            }))
            .unwrap(),
        )
        .unwrap();
        let result = handle_apply_template(
            &json!({
                "schematic": schematic,
                "template_id": "test_flag",
                "position_x": 180.34,
                "position_y": 101.6,
                "ref_start": 100
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(!result.is_error, "{body}");
        let ratios = &body["power_flags_placed"][0]["text_ratios"];
        assert_eq!(ratios["source"], "assumed_defaults", "{body}");
        assert_eq!(ratios["reason"], "unreadable_project", "{body}");
    }

    #[tokio::test]
    async fn apply_template_writes_template_footprints_power_flags_and_no_connects() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_writes_template_footprints_power_flags_and_no_connects",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        install_power_flag_library(dir.path());
        std::fs::write(
            user_templates_dir().unwrap().join("flags.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_flags",
                "name": "Flags",
                "description": "Footprint, power flag and no-connect fixture",
                "category": "test",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k",
                     "quantity": 2, "footprint": "Resistor_SMD:R_0402_1005Metric"}
                ],
                "connections": [
                    {"from": "R1.1", "to_net": "VCC_3V3"},
                    {"from": "R1.2", "to_net": "GND"},
                    {"from": "R2.1", "to_net": "SIG"}
                ],
                "pwr_flags": ["VCC_3V3", "NO_SUCH_NET"],
                "no_connects": ["R2.2", "R1.1"],
                "design_notes": "test"
            }))
            .unwrap(),
        )
        .unwrap();
        let result = handle_apply_template(
            &json!({
                "schematic": schematic,
                "template_id": "test_flags",
                "position_x": 180.34,
                "position_y": 101.6,
                "ref_start": 100
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(!result.is_error, "{body}");

        assert_eq!(
            body["power_flags_placed"].as_array().unwrap().len(),
            1,
            "{body}"
        );
        let flag = &body["power_flags_placed"][0];
        assert_eq!(flag["net"], "VCC_3V3", "{body}");
        assert_eq!(flag["reference"], "R100.1", "{body}");
        let flag_reference = flag["symbol"].as_str().unwrap().to_string();
        assert!(flag_reference.starts_with("#FLG"), "{body}");
        let flag_unresolved = body["power_flags_unresolved"].as_array().unwrap();
        assert_eq!(flag_unresolved.len(), 1, "{body}");
        assert_eq!(flag_unresolved[0]["net"], "NO_SUCH_NET", "{body}");
        assert!(
            flag_unresolved[0]["reason"]
                .as_str()
                .unwrap()
                .contains("no connected pin"),
            "{body}"
        );

        assert_eq!(body["no_connects_placed"], json!(["R101.2"]), "{body}");
        let nc_unresolved = body["no_connects_unresolved"].as_array().unwrap();
        assert_eq!(nc_unresolved.len(), 1, "{body}");
        assert_eq!(nc_unresolved[0]["pin"], "R100.1", "{body}");
        assert!(
            nc_unresolved[0]["reason"]
                .as_str()
                .unwrap()
                .contains("already connected"),
            "{body}"
        );
        assert!(
            !body["unconnected_pins"]
                .as_array()
                .unwrap()
                .iter()
                .any(|pin| pin == "R101.2"),
            "{body}"
        );

        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let instances = copperpour_sexp::schematic::extract_symbol_instances(&tree);
        for reference in ["R100", "R101"] {
            let placed = instances
                .iter()
                .find(|instance| instance.reference == reference)
                .unwrap_or_else(|| panic!("{reference} is placed"));
            assert_eq!(
                placed.footprint, "Resistor_SMD:R_0402_1005Metric",
                "{reference}"
            );
        }
        let saved_flag = instances
            .iter()
            .find(|instance| instance.value == "PWR_FLAG")
            .expect("the PWR_FLAG is saved");
        assert_eq!(saved_flag.lib_id, "power:PWR_FLAG");
        assert_eq!(saved_flag.reference, flag_reference);

        let pin_endpoint = |reference: &str, number: &str| {
            let placed = crate::tools::placed_pins_by_reference(&tree);
            let (_, pins) = placed
                .iter()
                .find(|(instance, _)| instance.reference.as_str() == reference)
                .unwrap_or_else(|| panic!("{reference} is placed"));
            let (pin, transform) = pins
                .iter()
                .find(|(pin, _)| pin.number.as_str() == number)
                .unwrap_or_else(|| panic!("{reference}.{number} is drawn"));
            copperpour_sexp::schematic::pin_endpoint(pin, *transform)
        };
        let coincident = |a: (f64, f64), b: (f64, f64)| {
            copperpour_sexp::geometry::points_coincident(a.0, a.1, b.0, b.1, 0.01)
        };
        assert!(
            coincident(
                pin_endpoint(&flag_reference, "1"),
                pin_endpoint("R100", "1")
            ),
            "the PWR_FLAG pin sits on the connected pin's tip"
        );
        let no_connects = copperpour_sexp::schematic::extract_no_connects(&tree);
        let nc_endpoint = pin_endpoint("R101", "2");
        assert!(
            no_connects
                .iter()
                .any(|&point| coincident(point, nc_endpoint)),
            "the no-connect flag sits on R101.2: {no_connects:?} vs {nc_endpoint:?}"
        );
    }

    #[tokio::test]
    async fn apply_template_skips_power_flags_for_rails_with_a_power_output() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_skips_power_flags_for_rails_with_a_power_output",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        install_power_flag_library(dir.path());
        for (id, net) in [("rail_first", "VCC_3V3"), ("rail_second", "VCC_3V3")] {
            std::fs::write(
                user_templates_dir().unwrap().join(format!("{id}.json")),
                serde_json::to_vec_pretty(&json!({
                    "id": id,
                    "components": [
                        {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k"}
                    ],
                    "connections": [
                        {"from": "R1.1", "to_net": net},
                        {"from": "R1.2", "to_net": "GND"}
                    ],
                    "pwr_flags": [net, "GND"]
                }))
                .unwrap(),
            )
            .unwrap();
        }
        for (id, x, y, ref_start) in [
            ("rail_first", 180.34, 101.6, 100),
            ("rail_second", 220.98, 101.6, 110),
        ] {
            let result = handle_apply_template(
                &json!({
                    "schematic": schematic,
                    "template_id": id,
                    "position_x": x,
                    "position_y": y,
                    "ref_start": ref_start
                }),
                &test_ctx(),
            )
            .await
            .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
            assert!(!result.is_error, "{id}: {body}");
            let flags = body["power_flags_placed"].as_array().unwrap();
            assert_eq!(flags.len(), 2, "{id}: {body}");
            if id == "rail_first" {
                assert!(
                    flags.iter().all(|flag| flag["symbol"].is_string()),
                    "{body}"
                );
            } else {
                assert!(
                    flags
                        .iter()
                        .all(|flag| flag["already_driven"] == json!(true)
                            && flag["driven_by"]
                                .as_array()
                                .is_some_and(|drivers| !drivers.is_empty())),
                    "{body}"
                );
            }
        }
        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let flag_count = copperpour_sexp::schematic::extract_symbol_instances(&tree)
            .iter()
            .filter(|instance| instance.value == "PWR_FLAG")
            .count();
        assert_eq!(flag_count, 2, "only the first template adds PWR_FLAGs");
    }

    #[tokio::test]
    async fn apply_template_reports_power_flags_redundant_with_a_later_power_output() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reports_power_flags_redundant_with_a_later_power_output",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("ldo_enable.kicad_sch");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../copperpour-core/tests/fixtures/block_placement_kicad10/ldo_enable/ldo_enable.kicad_sch"
            ),
            &schematic,
        )
        .unwrap();
        std::fs::write(dir.path().join("ldo_enable.kicad_pro"), "{}\n").unwrap();
        install_power_flag_library(dir.path());
        std::fs::create_dir_all(user_templates_dir().unwrap()).unwrap();
        std::fs::write(
            user_templates_dir().unwrap().join("flag_rail.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_flag_rail",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k"}
                ],
                "connections": [{"from": "R1.1", "to_net": "VCC_3V3"}],
                "pwr_flags": ["VCC_3V3"]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            user_templates_dir().unwrap().join("ldo_output.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_ldo_output",
                "components": [
                    {"ref_prefix": "U", "lib_id": "Regulator_Linear:AP2112K-3.3", "value": "AP2112K-3.3"}
                ],
                "connections": [
                    {"from": "U.VOUT", "to_net": "VCC_3V3"},
                    {"from": "U.VIN", "to_net": "VIN"}
                ],
                "pwr_flags": ["VIN"]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            user_templates_dir().unwrap().join("no_output.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_no_output",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "10k"}
                ],
                "connections": [{"from": "R1.1", "to_net": "VCC_3V3"}]
            }))
            .unwrap(),
        )
        .unwrap();
        async fn apply(schematic: &Path, id: &str, x: f64, ref_start: usize) -> serde_json::Value {
            let result = handle_apply_template(
                &json!({
                    "schematic": schematic,
                    "template_id": id,
                    "position_x": x,
                    "position_y": 101.6,
                    "ref_start": ref_start
                }),
                &test_ctx(),
            )
            .await
            .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
            assert!(!result.is_error, "{id}: {body}");
            body
        }
        let first = apply(&schematic, "test_flag_rail", 180.34, 100).await;
        assert_eq!(first["redundant_power_flags"], json!([]), "{first}");
        let flag_reference = first["power_flags_placed"][0]["symbol"]
            .as_str()
            .expect("flag symbol")
            .to_string();
        let second = apply(&schematic, "test_ldo_output", 220.98, 110).await;
        assert_eq!(
            second["redundant_power_flags"],
            json!([{
                "net": "VCC_3V3",
                "flag": flag_reference,
                "driven_by": ["U110.5"]
            }]),
            "{second}"
        );
        let third = apply(&schematic, "test_no_output", 261.62, 120).await;
        assert_eq!(
            third["redundant_power_flags"],
            json!([]),
            "a later template without a power output reports no redundant flag: {third}"
        );
        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let instances = copperpour_sexp::schematic::extract_symbol_instances(&tree);
        assert!(
            instances
                .iter()
                .any(|instance| instance.reference == flag_reference),
            "the redundant PWR_FLAG stays on the sheet for the caller to delete"
        );
    }

    #[test]
    fn uncertain_marker_context_omits_redundant_flags_before_check() {
        let wiring = TemplateWiring {
            made: Vec::new(),
            unresolved: Vec::new(),
            unconnected: vec!["R100.1".to_string()],
            joined_existing: Vec::new(),
        };
        let context = uncertain_marker_context(
            "test_uncertain",
            &[],
            &wiring,
            None,
            None,
            &["R100.1"],
            None,
        );
        let result = uncertain_power_flag_result(
            Path::new("test.kicad_sch"),
            "VCC_3V3",
            "R100.2",
            "the write may have landed",
            &[],
            &[],
            &[],
        );
        let merged = merge_uncertain_fields(result, context);
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&merged)).unwrap();
        assert!(merged.is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert!(
            body.get("redundant_power_flags").is_none(),
            "the check did not run before the PWR_FLAG write: {body}"
        );
    }

    #[test]
    fn uncertain_marker_context_keeps_completed_work() {
        let placed = vec![json!({"reference": "R100", "lib_id": "Device:R"})];
        let wiring = TemplateWiring {
            made: vec![json!({"net": "VCC_3V3", "pins": ["R100.1"]})],
            unresolved: vec![json!({"reason": "unresolved connection"})],
            unconnected: vec!["R100.2".to_string()],
            joined_existing: vec!["VCC_3V3".to_string()],
        };
        let flags_placed =
            vec![json!({"net": "VCC_3V3", "reference": "R100.1", "symbol": "#FLG01"})];
        let flags_unresolved = vec![json!({"net": "VIN", "reason": "blocked"})];
        let redundant = vec![json!({"net": "VCC_3V3", "flag": "#FLG00", "driven_by": ["U100.5"]})];
        let context = uncertain_marker_context(
            "test_uncertain",
            &placed,
            &wiring,
            Some((&flags_placed, &flags_unresolved)),
            Some(&redundant),
            &[],
            Some("unsupported_paper_size"),
        );
        let result = uncertain_no_connect_result(
            Path::new("test.kicad_sch"),
            &["R101.2".to_string()],
            "the write may have landed",
            &[],
            &[],
        );
        let merged = merge_uncertain_fields(result, context);
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&merged)).unwrap();
        assert!(merged.is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert_eq!(body["template"], "test_uncertain", "{body}");
        assert_eq!(body["components_placed"], json!(placed), "{body}");
        assert_eq!(body["connections_made"], json!(wiring.made), "{body}");
        assert_eq!(
            body["connections_unresolved"],
            json!(wiring.unresolved),
            "{body}"
        );
        assert_eq!(body["unconnected_pins"], json!(["R100.2"]), "{body}");
        assert_eq!(body["joined_existing_nets"], json!(["VCC_3V3"]), "{body}");
        assert_eq!(body["power_flags_placed"], json!(flags_placed), "{body}");
        assert_eq!(
            body["power_flags_unresolved"],
            json!(flags_unresolved),
            "{body}"
        );
        assert_eq!(body["redundant_power_flags"], json!(redundant), "{body}");
        assert_eq!(
            body["drawing_area_unavailable"], "unsupported_paper_size",
            "{body}"
        );
        assert_eq!(
            body["markers_not_attempted"]["power_flags"],
            json!([]),
            "{body}"
        );
        assert_eq!(
            body["markers_not_attempted"]["no_connects"],
            json!([]),
            "{body}"
        );
        assert_eq!(body["uncertain_target"]["kind"], "no_connect", "{body}");
    }

    #[tokio::test]
    async fn apply_template_refuses_malformed_marker_fields_before_placement() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_refuses_malformed_marker_fields_before_placement",
        ) {
            return;
        }
        let (_dir, schematic) = template_fixture();
        let before = std::fs::read(&schematic).unwrap();
        let cases = [
            (
                "bad_footprint",
                json!({
                    "id": "bad_footprint",
                    "components": [
                        {"ref_prefix": "R", "lib_id": "Device:R", "footprint": 4}
                    ]
                }),
            ),
            (
                "bad_pwr_flags",
                json!({
                    "id": "bad_pwr_flags",
                    "components": [{"ref_prefix": "R", "lib_id": "Device:R"}],
                    "pwr_flags": "VCC_3V3"
                }),
            ),
            (
                "bad_pwr_flag_entry",
                json!({
                    "id": "bad_pwr_flag_entry",
                    "components": [{"ref_prefix": "R", "lib_id": "Device:R"}],
                    "pwr_flags": ["VCC_3V3", 7]
                }),
            ),
            (
                "bad_no_connects",
                json!({
                    "id": "bad_no_connects",
                    "components": [{"ref_prefix": "R", "lib_id": "Device:R"}],
                    "no_connects": [["R.1"]]
                }),
            ),
        ];
        for (id, template) in cases {
            std::fs::write(
                user_templates_dir().unwrap().join(format!("{id}.json")),
                serde_json::to_vec(&template).unwrap(),
            )
            .unwrap();
            let result = handle_apply_template(
                &json!({"schematic": schematic, "template_id": id}),
                &test_ctx(),
            )
            .await
            .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
            assert!(result.is_error, "{id}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{id}: {body}");
            assert_eq!(body["error"]["field"], "template_id", "{id}: {body}");
            assert_eq!(std::fs::read(&schematic).unwrap(), before, "{id}");
        }
    }

    #[tokio::test]
    async fn apply_template_reports_blocked_power_flags_and_unresolved_no_connect_pins() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reports_blocked_power_flags_and_unresolved_no_connect_pins",
        ) {
            return;
        }
        let (_dir, schematic) = template_fixture();
        // A global table that maps power to a missing file keeps the installed
        // KiCad libraries out, so the PWR_FLAG write fails before writing.
        let config_dir = copperpour_tool_api::tools::kicad_config_dir()
            .expect("isolated KiCad config directory");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("sym-lib-table"),
            "(sym_lib_table\n  (version 7)\n  (lib (name \"power\") (type \"KiCad\") (uri \"${KIPRJMOD}/missing.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
        )
        .unwrap();
        std::fs::write(
            user_templates_dir().unwrap().join("blocked_markers.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_blocked_markers",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k", "quantity": 2}
                ],
                "connections": [{"from": "R1.1", "to_net": "VCC_3V3"}],
                "pwr_flags": ["VCC_3V3"],
                "no_connects": ["R9.1", "R2.9", "R2.2"]
            }))
            .unwrap(),
        )
        .unwrap();
        let result = handle_apply_template(
            &json!({
                "schematic": schematic,
                "template_id": "test_blocked_markers",
                "position_x": 180.34,
                "position_y": 101.6,
                "ref_start": 100
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(!result.is_error, "{body}");

        assert_eq!(body["power_flags_placed"], json!([]), "{body}");
        let flags = body["power_flags_unresolved"].as_array().unwrap();
        assert_eq!(flags.len(), 1, "{body}");
        assert_eq!(flags[0]["net"], "VCC_3V3", "{body}");
        assert!(
            flags[0]["reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty()),
            "{body}"
        );

        let unresolved = body["no_connects_unresolved"].as_array().unwrap();
        let reasons: Vec<&str> = unresolved
            .iter()
            .filter_map(|entry| entry["reason"].as_str())
            .collect();
        assert!(
            reasons.iter().any(|reason| reason.contains("no part 'R9'")),
            "{body}"
        );
        assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("no pin numbered or named '9'")),
            "{body}"
        );
        assert_eq!(body["no_connects_placed"], json!(["R101.2"]), "{body}");

        let (_, tree) = copperpour_sexp::schematic::read_schematic(&schematic).unwrap();
        let instances = copperpour_sexp::schematic::extract_symbol_instances(&tree);
        assert!(
            !instances
                .iter()
                .any(|instance| instance.value == "PWR_FLAG"),
            "no PWR_FLAG is written when the power symbol cannot be resolved"
        );
    }

    #[tokio::test]
    async fn apply_template_reports_an_uncertain_power_flag_with_its_target_and_completed_work() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reports_an_uncertain_power_flag_with_its_target_and_completed_work",
        ) {
            return;
        }
        let (dir, schematic) = template_fixture();
        install_power_flag_library(dir.path());
        std::fs::write(
            user_templates_dir().unwrap().join("pwr_setup.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_pwr_setup",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k"}
                ],
                "connections": [
                    {"from": "R1.1", "to_net": "VCC_3V3"},
                    {"from": "R1.2", "to_net": "GND"}
                ],
                "pwr_flags": ["VCC_3V3"]
            }))
            .unwrap(),
        )
        .unwrap();
        let result = handle_apply_template(
            &json!({
                "schematic": schematic,
                "template_id": "test_pwr_setup",
                "position_x": 180.34,
                "position_y": 101.6,
                "ref_start": 100
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(!result.is_error, "{body}");
        let before = std::fs::read_to_string(&schematic).unwrap();
        copperpour_sexp::writer::test_hooks::save_after_replace(&schematic, before.clone());
        let wiring = TemplateWiring {
            made: vec![
                json!({"net": "VCC_3V3", "pins": ["R100.1"]}),
                json!({"net": "GND", "pins": ["R100.2"]}),
            ],
            unresolved: Vec::new(),
            unconnected: Vec::new(),
            joined_existing: Vec::new(),
        };
        let tmpl = json!({"id": "test_pwr_uncertain", "pwr_flags": ["VCC_3V3", "GND"]});
        let result = place_template_power_flags(
            &schematic,
            &tmpl,
            &std::collections::HashMap::<String, String>::new(),
            &wiring,
            &test_ctx(),
        )
        .await
        .expect_err("the readback mismatch is uncertain");
        assert!(!copperpour_sexp::writer::test_hooks::armed(&schematic));
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(result.is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert_eq!(body["uncertain_target"]["kind"], "pwr_flag", "{body}");
        assert_eq!(body["uncertain_target"]["net"], "GND", "{body}");
        assert_eq!(body["uncertain_target"]["pin"], "R100.2", "{body}");
        assert!(
            body["error"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("Inspect the sheet")),
            "{body}"
        );
        let flags = body["power_flags_placed"].as_array().unwrap();
        assert_eq!(flags.len(), 1, "{body}");
        assert_eq!(flags[0]["net"], "VCC_3V3", "{body}");
        assert_eq!(flags[0]["already_driven"], true, "{body}");
        assert_eq!(
            body["markers_not_attempted"]["power_flags"],
            json!([]),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&schematic).unwrap(), before);
    }

    #[tokio::test]
    async fn apply_template_reports_uncertain_no_connect_flags_with_their_target() {
        if !in_isolated_home(
            "tools::templates::tests::apply_template_reports_uncertain_no_connect_flags_with_their_target",
        ) {
            return;
        }
        let (_dir, schematic) = template_fixture();
        std::fs::write(
            user_templates_dir().unwrap().join("nc_setup.json"),
            serde_json::to_vec_pretty(&json!({
                "id": "test_nc_setup",
                "components": [
                    {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k"}
                ],
                "connections": []
            }))
            .unwrap(),
        )
        .unwrap();
        let result = handle_apply_template(
            &json!({
                "schematic": schematic,
                "template_id": "test_nc_setup",
                "position_x": 180.34,
                "position_y": 101.6,
                "ref_start": 100
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(!result.is_error, "{body}");
        let before = std::fs::read_to_string(&schematic).unwrap();
        copperpour_sexp::writer::test_hooks::save_after_replace(&schematic, before.clone());
        let wiring = TemplateWiring {
            made: Vec::new(),
            unresolved: Vec::new(),
            unconnected: vec!["R100.2".to_string()],
            joined_existing: Vec::new(),
        };
        let tmpl = json!({
            "id": "test_nc_uncertain",
            "components": [
                {"ref_prefix": "R", "lib_id": "Device:R", "value": "4.7k"}
            ],
            "no_connects": ["R1.2"]
        });
        let result = place_template_no_connects(&schematic, &tmpl, 100, &wiring, &test_ctx())
            .await
            .expect_err("the readback mismatch is uncertain");
        assert!(!copperpour_sexp::writer::test_hooks::armed(&schematic));
        let body: serde_json::Value =
            serde_json::from_str(&crate::tools::sch_batch::error_text(&result)).unwrap();
        assert!(result.is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert_eq!(body["uncertain_target"]["kind"], "no_connect", "{body}");
        assert_eq!(
            body["uncertain_target"]["pins"],
            json!(["R100.2"]),
            "{body}"
        );
        assert!(
            body["error"]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("Inspect the sheet")),
            "{body}"
        );
        assert_eq!(body["no_connects_placed"], json!([]), "{body}");
        assert_eq!(std::fs::read_to_string(&schematic).unwrap(), before);
    }
}
