// Fullscreen scene: the frame marker on top, deterministic motion below, and a
// per-pixel loop whose length sets the GPU load.
cbuffer Frame : register(b0)
{
    uint frame;
    uint iterations;
    uint seed;
    uint marker_height;
    float2 resolution;
    uint cells_low;
    uint cells_high;
};

#define CELLS 36

float4 vs_main(uint id : SV_VertexID) : SV_Position
{
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float hash(uint2 p)
{
    uint h = p.x * 374761393u + p.y * 668265263u + seed * 2246822519u;
    h = (h ^ (h >> 13)) * 1274126177u;
    return (h & 0xFFFFu) / 65535.0;
}

float4 ps_main(float4 position : SV_Position) : SV_Target
{
    uint2 pixel = uint2(position.xy);
    if (pixel.y < marker_height) {
        uint cell = min(uint(position.x / resolution.x * CELLS), CELLS - 1);
        uint bits = cell < 32 ? cells_low >> cell : cells_high >> (cell - 32);
        return float4((bits & 1).xxx, 1);
    }

    float2 uv = position.xy / resolution;
    float t = frame / 60.0;
    // Scrolling bars (horizontal motion) and a moving checkerboard (fine detail).
    float bars = step(0.5, frac(uv.x * 12.0 + t * 0.35));
    float2 moved = position.xy + float2(frame * 3.0, frame * 1.0);
    float check = (uint(moved.x / 24) + uint(moved.y / 24)) & 1;
    float3 color = float3(uv.x, uv.y, 0.5 + 0.5 * sin(t + uv.x * 6.0));
    color = lerp(color, bars.xxx, uv.y > 0.66 ? 0.5 : 0.0);
    color = lerp(color, check.xxx, uv.x < 0.33 ? 0.35 : 0.0);
    // A noisy block: high entropy for the encoder.
    if (uv.x > 0.66 && uv.y < 0.4) {
        color = hash(pixel / 2 + uint2(frame, frame * 7)).xxx;
    }

    // The load: arithmetic the compiler cannot remove, because it feeds colour.
    float acc = hash(pixel);
    [loop] for (uint i = 0; i < iterations; i++) {
        acc = frac(sin(acc * 12.9898 + i * 0.1) * 43758.5453) + sqrt(abs(acc)) * 0.001;
    }
    return float4(saturate(color + (acc - acc) + frac(acc) * 0.002), 1);
}
