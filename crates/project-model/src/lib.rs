pub mod history;
pub mod id;
pub mod io;
pub mod model;
pub mod ops;
pub mod time;

pub use history::{DEFAULT_MAX_HISTORY, DraftSession, ProjectHistory};
pub use id::{AssetId, ClipId, LinkId, MarkerId, TrackId};
pub use io::{LoadResult, ProjectIoError, load_project, save_project};
pub use model::{
    AspectPreset, Clip, ClipKind, ClipTransform, ColorGrade, FadeCurve, Marker, MarkerTint,
    MediaAsset, MediaKind, PROJECT_SCHEMA_VERSION, Project, Rgba, TextStyle, Track, TrackKind,
    Transition, TransitionKind, db_to_linear,
};
pub use ops::{ActiveAudioClip, ActiveVideoLayer, TransitionSpan};
