use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShapeClip {
    pub style: ShapeStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ShapeKind {
    /// Rectangle, square until given a height.
    Square,
    /// Ellipse, a disc until given a height.
    Circle,
    /// Point up.
    Triangle,
    /// Rectangle leaning right.
    Parallelogram,
    /// Rectangle narrower at the top.
    Trapezoid,
    /// A straight stroke.
    Line,
    /// A line with an arrowhead on its end.
    Arrow,
    /// A regular polygon, a point up.
    Polygon,
    /// A star.
    Star,
    /// A heart.
    Heart,
}

impl Default for ShapeKind {
    fn default() -> Self {
        ShapeKind::Square
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShapeStyle {
    pub kind: ShapeKind,
    /// Fill colour as an ARGB hex string, like text colours.
    pub fill_color: String,
    /// Gradient end colour as an ARGB hex string; `None` is a flat fill.
    #[serde(default)]
    pub gradient_end: Option<String>,
    /// Gradient direction in degrees: 0 runs left to right.
    #[serde(default)]
    pub gradient_angle: f32,
    /// Radial gradient from the centre instead of linear.
    #[serde(default)]
    pub gradient_radial: bool,
    pub stroke_color: Option<String>,
    /// Stroke thickness as a share of frame height.
    #[serde(default)]
    pub stroke_width: f32,
    /// Width as a share of frame height.
    pub width: f32,
    /// Height as a share of frame height; zero uses the kind's own proportion.
    #[serde(default)]
    pub height: f32,
    /// Roundness of square corners, 0..1.
    #[serde(default)]
    pub corner_radius: f32,
    /// Polygon side count, 3..12.
    #[serde(default = "default_sides")]
    pub sides: u32,
    /// Star point count, 3..24.
    #[serde(default = "default_points")]
    pub points: u32,
    /// Star inner corner distance as a share of outer radius, 0..1.
    #[serde(default = "default_inner_radius")]
    pub inner_radius: f32,
    pub position_x: f32,
    pub position_y: f32,
    /// Clockwise rotation in degrees.
    #[serde(default)]
    pub rotation: f32,
}

fn default_sides() -> u32 {
    6
}

fn default_points() -> u32 {
    5
}

fn default_inner_radius() -> f32 {
    0.5
}

impl Default for ShapeStyle {
    fn default() -> Self {
        Self {
            kind: ShapeKind::Square,
            fill_color: "FFFFD75E".into(),
            gradient_end: None,
            gradient_angle: 0.0,
            gradient_radial: false,
            stroke_color: None,
            stroke_width: 0.0,
            width: 0.3,
            height: 0.0,
            corner_radius: 0.0,
            sides: default_sides(),
            points: default_points(),
            inner_radius: default_inner_radius(),
            position_x: 0.5,
            position_y: 0.5,
            rotation: 0.0,
        }
    }
}

impl ShapeStyle {
    /// Height/width proportion when `height` is not set explicitly.
    pub fn aspect(&self) -> f32 {
        match self.kind {
            ShapeKind::Circle => 1.0,
            ShapeKind::Triangle => 0.866,
            ShapeKind::Parallelogram | ShapeKind::Trapezoid => 0.6,
            ShapeKind::Heart => 0.9,
            _ => 1.0,
        }
    }

    pub fn resolved_height(&self) -> f32 {
        if self.height > 0.0 {
            self.height
        } else {
            self.width.max(0.0) * self.aspect()
        }
    }
}
