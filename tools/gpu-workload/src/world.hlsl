// A game-like view for picture quality measurements (ADR-040): textured ground
// seen by a moving camera, sharp coloured objects, particles and a fine HUD.
// Appended to scene.hlsl, whose constants, hash and vertex shader it uses.
// Everything repeats every PERIOD frames, so any window of that many source
// frames holds the same content, wherever a recorder's clip starts.

#define PERIOD 600
#define TURN 6.2831853

float lattice(int2 cell)
{
    return hash(asuint(cell));
}

float value_noise(float2 p)
{
    int2 cell = int2(floor(p));
    float2 f = frac(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = lerp(lattice(cell), lattice(cell + int2(1, 0)), f.x);
    float b = lerp(lattice(cell + int2(0, 1)), lattice(cell + int2(1, 1)), f.x);
    return lerp(a, b, f.y);
}

// Octaves finer than a pixel fade out, as a game's mipmaps do.
float detail(float2 p, float footprint)
{
    float sum = 0.0;
    float amplitude = 0.5;
    float frequency = 1.0;
    [unroll] for (int octave = 0; octave < 6; octave++) {
        float visible = saturate(1.0 / (frequency * footprint * 2.0) - 0.5);
        sum += amplitude * lerp(0.5, value_noise(p * frequency + octave * 17.0), visible);
        amplitude *= 0.6;
        frequency *= 2.3;
    }
    return sum;
}

float3 sky(float3 ray, float drift)
{
    float height = saturate(ray.y * 2.2);
    float3 color = lerp(float3(0.74, 0.80, 0.86), float3(0.20, 0.38, 0.70), height);
    float2 plane = ray.xz / (ray.y + 0.12);
    float cloud = value_noise(plane * 1.4 + drift) * 0.65 + value_noise(plane * 4.1 - drift) * 0.35;
    return lerp(color, float3(0.95, 0.96, 0.97), smoothstep(0.55, 0.85, cloud) * height);
}

float3 ground(float2 p, float distance_away, float down)
{
    float footprint = distance_away * 0.0012 / max(down, 0.04);
    float fine = detail(p * 1.7, footprint * 1.7);
    float patches = value_noise(p * 0.23);
    float3 color = lerp(float3(0.20, 0.34, 0.12), float3(0.46, 0.36, 0.22), smoothstep(0.35, 0.65, patches));
    color *= 0.45 + fine * 1.1;
    float2 tile = abs(frac(p * 0.5) - 0.5);
    float seam = smoothstep(0.5 - max(footprint, 0.012), 0.5, max(tile.x, tile.y));
    return lerp(color, float3(0.12, 0.11, 0.10), seam * saturate(0.05 / footprint));
}

// Striped columns on a grid: sharp edges and saturated colour in motion.
void columns(float3 eye, float3 ray, inout float nearest, inout float3 color)
{
    static const float3 paint[4] = {
        float3(0.85, 0.12, 0.10), float3(0.10, 0.30, 0.85),
        float3(0.95, 0.75, 0.08), float3(0.12, 0.70, 0.55)
    };
    [unroll] for (int i = 0; i < 16; i++) {
        float2 centre = float2((i % 4) * 3.4 - 5.1 + hash(uint2(i, 11)), 4.0 + (i / 4) * 4.6 + hash(uint2(i, 23)) * 2.0);
        float radius = 0.22 + hash(uint2(i, 37)) * 0.2;
        float2 from = eye.xz - centre;
        float a = dot(ray.xz, ray.xz);
        float b = dot(from, ray.xz);
        float c = dot(from, from) - radius * radius;
        float inside = b * b - a * c;
        if (inside > 0.0) {
            float t = (-b - sqrt(inside)) / a;
            float y = eye.y + ray.y * t;
            if (t > 0.1 && t < nearest && y > 0.0 && y < 2.9) {
                float2 normal = (from + ray.xz * t) / radius;
                float light = 0.35 + 0.65 * saturate(dot(normal, normalize(float2(0.6, -0.8))));
                float stripe = step(0.5, frac(y * 3.0));
                float seams = step(0.9, frac(atan2(normal.y, normal.x) * 12.0 / TURN));
                nearest = t;
                color = paint[i % 4] * light * (0.75 + 0.25 * stripe) * (1.0 - 0.6 * seams);
            }
        }
    }
}

void orbs(float3 eye, float3 ray, uint f, inout float nearest, inout float3 color)
{
    [unroll] for (int i = 0; i < 4; i++) {
        float angle = TURN * f * (i + 1) / PERIOD + i * 1.7;
        float3 centre = float3(cos(angle) * 2.6, 1.2 + 0.4 * sin(angle * 2.0), 9.0 + sin(angle) * 3.0 + i);
        float3 from = eye - centre;
        float b = dot(from, ray);
        float inside = b * b - dot(from, from) + 0.16;
        float t = -b - sqrt(max(inside, 0.0));
        if (inside > 0.0 && t > 0.1 && t < nearest) {
            float3 normal = normalize(from + ray * t);
            float light = 0.25 + 0.75 * saturate(dot(normal, normalize(float3(0.5, 0.8, -0.4))));
            nearest = t;
            color = float3(0.9, 0.45 + 0.12 * i, 0.15) * light + pow(light, 24.0) * 0.6;
        }
    }
}

float3 particles(float2 screen, uint f, float3 color)
{
    [unroll] for (int i = 0; i < 40; i++) {
        float2 start = float2(hash(uint2(i, 101)), hash(uint2(i, 131)));
        // Whole turns per period keep the path periodic.
        float2 turns = float2(1 + i % 3, 2 + i % 4);
        float2 at = frac(start + turns * f / PERIOD) * resolution;
        float size = 1.5 + hash(uint2(i, 151)) * 3.0;
        float glow = saturate(1.0 - length(screen - at) / size);
        color = lerp(color, float3(1.0, 0.92, 0.65), glow);
    }
    return color;
}

// Static panels with one-pixel and two-pixel strokes, a health bar, a counter
// that changes twice a second and a crosshair.
float3 hud(float2 screen, uint f, float3 color)
{
    float2 panel = screen - float2(40.0, resolution.y - 190.0);
    if (all(panel >= 0.0) && panel.x < 520.0 && panel.y < 150.0) {
        color *= 0.35;
        if (panel.y > 112.0 && panel.y < 134.0 && panel.x > 16.0 && panel.x < 500.0) {
            color = panel.x < 360.0 ? float3(0.90, 0.10, 0.12) : float3(0.25, 0.04, 0.05);
        }
        float2 text = panel - float2(16.0, 14.0);
        if (text.x >= 0.0 && text.x < 480.0 && text.y >= 0.0 && text.y < 80.0) {
            uint2 glyph = uint2(text / float2(12.0, 20.0));
            uint2 dot_at = uint2(fmod(text, float2(12.0, 20.0)) / 2.0);
            uint changing = glyph.y == 3 ? f / 30 : 0;
            if (dot_at.x < 5 && dot_at.y < 7) {
                float on = step(0.52, hash(uint2(glyph.x * 31 + dot_at.x + changing * 977, glyph.y * 53 + dot_at.y)));
                float3 ink = glyph.y == 0 ? float3(0.2, 1.0, 0.3) : glyph.y == 1 ? float3(1.0, 0.3, 0.25) : float3(0.93, 0.95, 1.0);
                color = lerp(color, ink, on);
            }
        }
    }
    float2 map = screen - float2(resolution.x - 260.0, 70.0);
    if (all(map >= 0.0) && all(map < 220.0)) {
        color = color * 0.4 + ((uint(map.x) % 22 == 0 || uint(map.y) % 22 == 0) ? 0.35 : 0.0);
        float2 blip = 110.0 + 80.0 * float2(cos(TURN * f / PERIOD * 3.0), sin(TURN * f / PERIOD * 2.0));
        color = length(map - blip) < 5.0 ? float3(1.0, 0.2, 0.9) : color;
    }
    float2 centre = abs(screen - resolution * 0.5);
    if ((centre.x < 1.0 && centre.y > 5.0 && centre.y < 16.0) || (centre.y < 1.0 && centre.x > 5.0 && centre.x < 16.0)) {
        color = float3(1.0, 1.0, 1.0);
    }
    return color;
}

float4 ps_world(float4 position : SV_Position) : SV_Target
{
    uint2 pixel = uint2(position.xy);
    if (pixel.y < marker_height) {
        uint cell = min(uint(position.x / resolution.x * CELLS), CELLS - 1);
        uint bits = cell < 32 ? cells_low >> cell : cells_high >> (cell - 32);
        return float4((bits & 1).xxx, 1);
    }

    // The camera: walks (0-179), flicks to the side and part of the way back
    // (180-299), holds still (300-419), then strafes while turning (420-599).
    // The jump back to the start is the one cut of each period.
    uint f = frame % PERIOD;
    float walk = min(f, 180u);
    float strafe = f > 420 ? f - 420 : 0;
    float yaw = 0.04 * sin(walk * TURN / 90.0) + 2.2 * smoothstep(180.0, 215.0, f)
        - 1.9 * smoothstep(260.0, 285.0, f) + strafe * 0.0035;
    float3 eye = float3(strafe * 0.022, 1.6 + 0.04 * sin(walk * TURN / 30.0), walk * 0.034);

    float2 uv = (position.xy - resolution * 0.5) / resolution.y;
    float3 view = normalize(float3(uv.x * 1.2, -uv.y * 1.2 - 0.06, 1.0));
    float3 ray = float3(view.x * cos(yaw) + view.z * sin(yaw), view.y, view.z * cos(yaw) - view.x * sin(yaw));

    float nearest = 1e6;
    float3 color = sky(ray, sin(TURN * f / PERIOD) * 0.35);
    if (ray.y < -0.001) {
        nearest = -eye.y / ray.y;
        float fog = saturate(nearest / 70.0);
        color = lerp(ground(eye.xz + ray.xz * nearest, nearest, -ray.y), float3(0.70, 0.76, 0.82), fog);
    }
    columns(eye, ray, nearest, color);
    orbs(eye, ray, f, nearest, color);
    color = hud(position.xy, f, particles(position.xy, f, color));

    // The same adjustable load as the other scene.
    float acc = hash(pixel);
    [loop] for (uint i = 0; i < iterations; i++) {
        acc = frac(sin(acc * 12.9898 + i * 0.1) * 43758.5453) + sqrt(abs(acc)) * 0.001;
    }
    return float4(saturate(color + frac(acc) * 0.002), 1);
}
