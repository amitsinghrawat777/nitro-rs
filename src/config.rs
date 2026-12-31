use std::fs;
use std::path::PathBuf;

pub const MIN_CURVE_TEMP_C: u8 = 30;
pub const MAX_CURVE_TEMP_C: u8 = 95;
pub const MIN_CURVE_FAN_PCT: u8 = 30;
pub const MAX_CURVE_FAN_PCT: u8 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurvePoint {
    pub temp_c: u8,
    pub fan_pct: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanCurveConfig {
    pub points: [CurvePoint; 4],
    pub hysteresis_c: u8,
}

impl Default for FanCurveConfig {
    fn default() -> Self {
        Self {
            points: [
                CurvePoint {
                    temp_c: 45,
                    fan_pct: 35,
                },
                CurvePoint {
                    temp_c: 60,
                    fan_pct: 50,
                },
                CurvePoint {
                    temp_c: 75,
                    fan_pct: 75,
                },
                CurvePoint {
                    temp_c: 85,
                    fan_pct: 100,
                },
            ],
            hysteresis_c: 3,
        }
    }
}

impl FanCurveConfig {
    pub fn normalized(&self) -> Self {
        let mut pts = self.points;
        for p in &mut pts {
            p.temp_c = p.temp_c.clamp(MIN_CURVE_TEMP_C, MAX_CURVE_TEMP_C);
            p.fan_pct = p.fan_pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT);
        }
        pts.sort_by_key(|p| p.temp_c);
        Self {
            points: pts,
            hysteresis_c: self.hysteresis_c.clamp(1, 10),
        }
    }

    pub fn evaluate(&self, temp_c: u32) -> u8 {
        let cfg = self.normalized();
        let pts = cfg.points;
        let t = temp_c as i32;

        if t <= pts[0].temp_c as i32 {
            return pts[0].fan_pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT);
        }
        if t >= pts[3].temp_c as i32 {
            return pts[3].fan_pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT);
        }

        for pair in pts.windows(2) {
            let p0 = pair[0];
            let p1 = pair[1];
            let t0 = p0.temp_c as i32;
            let t1 = p1.temp_c as i32;
            if t >= t0 && t <= t1 {
                if t1 == t0 {
                    return p1.fan_pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT);
                }
                let f0 = p0.fan_pct as f32;
                let f1 = p1.fan_pct as f32;
                let frac = (t - t0) as f32 / (t1 - t0) as f32;
                let pct = (f0 + frac * (f1 - f0)).round() as u8;
                return pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT);
            }
        }

        pts[3].fan_pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub hide_on_close: bool,
    pub link_fans: bool,
    pub auto_update: bool,
    pub custom_cpu_pct: u8,
    pub custom_gpu_pct: u8,
    pub curve: FanCurveConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            hide_on_close: true,
            link_fans: true,
            auto_update: true,
            custom_cpu_pct: 50,
            custom_gpu_pct: 50,
            curve: FanCurveConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> Option<PathBuf> {
        std::env::var_os("APPDATA")
            .map(|dir| PathBuf::from(dir).join("nitro-rs").join("config.ini"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(content) = fs::read_to_string(path) else {
            return Self::default();
        };

        let mut cfg = Self::default();
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            match k {
                "hide_on_close" => {
                    if let Ok(b) = v.parse::<bool>() {
                        cfg.hide_on_close = b;
                    }
                }
                "link_fans" => {
                    if let Ok(b) = v.parse::<bool>() {
                        cfg.link_fans = b;
                    }
                }
                "auto_update" => {
                    if let Ok(b) = v.parse::<bool>() {
                        cfg.auto_update = b;
                    }
                }
                "custom_cpu_pct" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.custom_cpu_pct = n.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT);
                    }
                }
                "custom_gpu_pct" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.custom_gpu_pct = n.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT);
                    }
                }
                "hysteresis_c" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.hysteresis_c = n.clamp(1, 10);
                    }
                }
                "p0_temp" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[0].temp_c = n;
                    }
                }
                "p0_fan" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[0].fan_pct = n;
                    }
                }
                "p1_temp" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[1].temp_c = n;
                    }
                }
                "p1_fan" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[1].fan_pct = n;
                    }
                }
                "p2_temp" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[2].temp_c = n;
                    }
                }
                "p2_fan" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[2].fan_pct = n;
                    }
                }
                "p3_temp" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[3].temp_c = n;
                    }
                }
                "p3_fan" => {
                    if let Ok(n) = v.parse::<u8>() {
                        cfg.curve.points[3].fan_pct = n;
                    }
                }
                _ => {}
            }
        }

        cfg.curve = cfg.curve.normalized();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = Self::config_path() else {
            return Err("APPDATA environment variable not set".into());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config dir: {e}"))?;
        }

        let curve = self.curve.normalized();
        let body = format!(
            "hide_on_close={}\n\
             link_fans={}\n\
             auto_update={}\n\
             custom_cpu_pct={}\n\
             custom_gpu_pct={}\n\
             hysteresis_c={}\n\
             p0_temp={}\n\
             p0_fan={}\n\
             p1_temp={}\n\
             p1_fan={}\n\
             p2_temp={}\n\
             p2_fan={}\n\
             p3_temp={}\n\
             p3_fan={}\n",
            self.hide_on_close,
            self.link_fans,
            self.auto_update,
            self.custom_cpu_pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT),
            self.custom_gpu_pct.clamp(MIN_CURVE_FAN_PCT, MAX_CURVE_FAN_PCT),
            curve.hysteresis_c,
            curve.points[0].temp_c,
            curve.points[0].fan_pct,
            curve.points[1].temp_c,
            curve.points[1].fan_pct,
            curve.points[2].temp_c,
            curve.points[2].fan_pct,
            curve.points[3].temp_c,
            curve.points[3].fan_pct,
        );

        fs::write(&path, body).map_err(|e| format!("Failed to write config: {e}"))
    }
}
