use serde::{Deserialize, Serialize};

/// The two games supported by TruckersMP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Game {
    Ets2,
    Ats,
}

impl Game {
    pub const ALL: [Game; 2] = [Game::Ets2, Game::Ats];

    pub fn app_id(self) -> u32 {
        match self {
            Game::Ets2 => 227300,
            Game::Ats => 270880,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Game::Ets2 => "Euro Truck Simulator 2",
            Game::Ats => "American Truck Simulator",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Game::Ets2 => "ETS2",
            Game::Ats => "ATS",
        }
    }

    pub fn steam_dir_name(self) -> &'static str {
        match self {
            Game::Ets2 => "Euro Truck Simulator 2",
            Game::Ats => "American Truck Simulator",
        }
    }

    pub fn exe_name(self) -> &'static str {
        match self {
            Game::Ets2 => "eurotrucks2.exe",
            Game::Ats => "amtrucks.exe",
        }
    }

    pub fn core_dll(self) -> &'static str {
        match self {
            Game::Ets2 => "core_ets2mp.dll",
            Game::Ats => "core_atsmp.dll",
        }
    }

    pub fn parse(value: &str) -> Option<Game> {
        match value.trim().to_ascii_lowercase().as_str() {
            "ets2" | "ets" | "eurotrucks2" => Some(Game::Ets2),
            "ats" | "amtrucks" => Some(Game::Ats),
            _ => None,
        }
    }

    pub fn api_key(self) -> &'static str {
        match self {
            Game::Ets2 => "ets2",
            Game::Ats => "ats",
        }
    }
}

/// Rendering back end passed to the game as `-rdevice`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rendering {
    Gl,
    Dx11,
}

impl Rendering {
    pub fn arg(self) -> &'static str {
        match self {
            Rendering::Gl => "gl",
            Rendering::Dx11 => "dx11",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Rendering::Gl => "OpenGL",
            Rendering::Dx11 => "Direct3D 11",
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Rendering::Gl => 0,
            Rendering::Dx11 => 1,
        }
    }

    pub fn from_index(index: i32) -> Rendering {
        match index {
            1 => Rendering::Dx11,
            _ => Rendering::Gl,
        }
    }
}
