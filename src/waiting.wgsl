struct Scene {
    // Where the widget is and its size, in pixels.
    bounds: vec4<f32>,
    // Dot spacing and corner radius in pixels, where the glint is, opacity.
    look: vec4<f32>,
    // How many blocks there are, 1 if output is linear.
    count: vec4<f32>,
    // Left, top, width and height in pixels, from the widget's corner.
    blocks: array<vec4<f32>, 96>,
}

@group(0) @binding(0) var<uniform> scene: Scene;

const GREY = vec3<f32>(0.62, 0.65, 0.72);
const COOL = vec3<f32>(0.702, 0.780, 0.902);
const BAND: f32 = 0.22;

@vertex
fn vertex(@builtin(vertex_index) at: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((at << 1u) & 2u), f32(at & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = position.xy - scene.bounds.xy;
    let pitch = scene.look.x;
    for (var index = 0; index < i32(scene.count.x); index++) {
        let block = scene.blocks[index];
        let half = block.zw * 0.5;
        let radius = min(scene.look.y, min(half.x, half.y));
        let from_middle = at - block.xy - half;
        let corner = abs(from_middle) - half + radius;
        let edge = length(max(corner, vec2<f32>(0.0))) + min(max(corner.x, corner.y), 0.0) - radius;
        let inside = clamp(0.5 - edge, 0.0, 1.0);
        if inside <= 0.0 {
            continue;
        }

        // A whole number of dots, centred in the block.
        let dots = max(floor(block.zw / pitch), vec2<f32>(1.0));
        let place = from_middle / pitch + dots * 0.5;
        let cell = floor(place);
        var dot = 0.0;
        if all(cell >= vec2<f32>(0.0)) && all(cell < dots) {
            let off = length((place - cell - 0.5) * pitch);
            dot = clamp(pitch * 0.18 - off + 0.5, 0.0, 1.0);
        }

        // One glint crosses every block together, leaning a little.
        let middle = block.xy + half + (cell + 0.5 - dots * 0.5) * pitch;
        let along = (middle.x + middle.y * 0.35) / (scene.bounds.z + scene.bounds.w * 0.35);
        let far = scene.look.z * (1.0 + 2.0 * BAND) - BAND;
        let glint = smoothstep(0.0, 1.0, 1.0 - abs(along - far) / BAND);

        // Lower blocks are fainter: how many results there will be is a guess.
        let depth = 1.0 - 0.65 * clamp(at.y / scene.bounds.w, 0.0, 1.0);
        let shown = inside * depth * scene.look.w;
        let plate = 0.15 + 0.04 * glint;
        let lit = dot * (0.25 + 0.6 * glint);
        let alpha = max(plate, lit) * shown;
        var light = mix(GREY, COOL, glint) * alpha;
        if scene.count.y > 0.5 {
            light = pow(light, vec3<f32>(2.2));
        }
        return vec4<f32>(light, alpha);
    }
    return vec4<f32>(0.0);
}
