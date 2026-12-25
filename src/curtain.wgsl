struct Scene {
    // Width, height and dot spacing in pixels, then how far the change is, 0 to 1.
    size: vec4<f32>,
    // How far it has closed and opened, seconds shown, 1 if output is linear.
    time: vec4<f32>,
    // The icon's brightness, row by row.
    icon: array<vec4<f32>, 169>,
}

@group(0) @binding(0) var<uniform> scene: Scene;

const SIDE: i32 = 26;
const WARM = vec3<f32>(0.980, 0.961, 0.922);
const COOL = vec3<f32>(0.702, 0.780, 0.902);
// How wide the edge of the wave is, as a share of the way to a corner.
const EDGE: f32 = 0.24;

@vertex
fn vertex(@builtin(vertex_index) at: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((at << 1u) & 2u), f32(at & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

fn disc(distance: f32, radius: f32) -> f32 {
    return clamp(radius - distance + 0.5, 0.0, 1.0) * clamp(radius, 0.0, 1.0);
}

fn noise(cell: vec2<f32>) -> f32 {
    return fract(sin(dot(cell, vec2<f32>(12.9898, 78.233))) * 43758.547);
}

// Where one dot is in a wave that has gone `far`, from 0 before it to 1 after.
fn wave(far: f32, away: f32) -> f32 {
    return smoothstep(0.0, 1.0, (far * (1.06 + EDGE) - away) / EDGE);
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pitch = scene.size.z;
    let middle = floor(scene.size.xy * 0.5);
    let place = (position.xy - middle) / pitch;
    let cell = floor(place);
    let off = length((place - cell - 0.5) * pitch);
    let away = length((cell + 0.5) * pitch) / length(middle) + 0.06 * noise(cell);

    let closed = wave(scene.time.x, away);
    let opened = wave(scene.time.y, away);
    // Black dots grow until they meet; holes grow in them the same way.
    let black = disc(off, closed * pitch * 0.76) * (1.0 - disc(off, opened * pitch * 0.76));

    // Dots light up as the wave goes through them.
    let crest = 4.0 * max(closed * (1.0 - closed), opened * (1.0 - opened));
    var light = WARM * disc(off, pitch * 0.17 * crest) * crest * 0.75;
    var alpha = disc(off, pitch * 0.17 * crest) * crest * 0.75;

    // What is left while Tivi changes: a faint field, with a slow ripple.
    let rest = closed * (1.0 - opened);
    let ripple = pow(0.5 + 0.5 * cos(6.2832 * (away * 1.6 - scene.time.z * 0.55)), 6.0);
    let field = disc(off, pitch * 0.085) * rest * (0.13 + 0.16 * ripple);
    light = max(light, COOL * field);
    alpha = max(alpha, field);

    let spot = vec2<i32>(cell) + SIDE / 2;
    if all(spot >= vec2<i32>(0)) && all(spot < vec2<i32>(SIDE)) {
        let index = spot.y * SIDE + spot.x;
        let ink = scene.icon[index / 4][index % 4];
        // It comes in from its middle, a little after the wave.
        let shown = smoothstep(0.35 + 0.4 * away, 0.8 + 0.4 * away, scene.time.x) * (1.0 - opened);
        let dot = disc(off, pitch * 0.38 * sqrt(ink) * shown) * ink * shown;
        light = max(light, WARM * dot);
        alpha = max(alpha, dot);
    }

    if scene.time.w > 0.5 {
        light = pow(light, vec3<f32>(2.2));
    }
    return vec4<f32>(light, max(alpha, black));
}
