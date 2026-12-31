use std::os::windows::process::CommandExt;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerPlan {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

pub fn list_power_plans() -> Result<Vec<PowerPlan>, String> {
    let out = Command::new("powercfg")
        .arg("/list")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to run powercfg /list: {e}"))?;

    if !out.status.success() {
        return Err(format!("powercfg /list failed with {}", out.status));
    }

    let text = String::from_utf8_lossy(&out.stdout);
    let mut plans = Vec::new();

    for line in text.lines() {
        if let Some(after_prefix) = line.split("Power Scheme GUID:").nth(1) {
            let trimmed = after_prefix.trim();
            let guid = match trimmed.split_whitespace().next() {
                Some(g) if is_valid_guid(g) => g.to_string(),
                _ => continue,
            };

            let active = line.trim_end().ends_with('*');
            let name = match (trimmed.find('('), trimmed.rfind(')')) {
                (Some(open), Some(close)) if close > open + 1 => {
                    trimmed[open + 1..close].trim().to_string()
                }
                _ => guid.clone(),
            };

            plans.push(PowerPlan { guid, name, active });
        }
    }

    let mut deduped: Vec<PowerPlan> = Vec::new();
    for plan in plans {
        if let Some(existing) = deduped
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(&plan.name))
        {
            if plan.active && !existing.active {
                *existing = plan;
            }
        } else {
            deduped.push(plan);
        }
    }

    Ok(deduped)
}

pub fn set_active_power_plan(guid: &str) -> Result<(), String> {
    if !is_valid_guid(guid) {
        return Err(format!("Invalid power plan GUID: {guid}"));
    }

    let out = Command::new("powercfg")
        .args(["/setactive", guid])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to run powercfg /setactive: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("powercfg /setactive failed: {}", stderr.trim()));
    }

    Ok(())
}

fn is_valid_guid(guid: &str) -> bool {
    guid.len() == 36 && guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}
