// The extra passes of a timeline phase (ADR-037). They draw over the scene into
// an off-screen target; the last pass puts it on screen and draws the frame
// marker again, sharp.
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

cbuffer PassValues : register(b1)
{
    uint particle_count;
    uint slice_count;
    uint pass_index;
    uint draw_index;
};

#define CELLS 36

uint mix(uint x)
{
    x = (x ^ (x >> 16)) * 0x7feb352du;
    x = (x ^ (x >> 15)) * 0x846ca68bu;
    return x ^ (x >> 16);
}

float unit(uint x)
{
    return (mix(x) & 0xFFFFFFu) / 16777215.0;
}

float4 vs_full(uint id : SV_VertexID) : SV_Position
{
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

struct Coloured
{
    float4 position : SV_Position;
    float4 colour : COLOR;
};

// One small moving quad per draw call.
Coloured vs_quad(uint id : SV_VertexID)
{
    static const float2 corners[6] = {
        float2(0, 0), float2(1, 0), float2(0, 1), float2(0, 1), float2(1, 0), float2(1, 1)
    };
    uint key = draw_index * 97u + seed;
    float2 at = float2(unit(key), unit(key + 1)) * 2 - 1;
    float2 velocity = float2(unit(key + 2), unit(key + 3)) - 0.5;
    at = frac((at + velocity * (frame / 90.0)) * 0.5 + 0.5) * 2 - 1;
    Coloured output;
    output.position = float4(at + corners[id] * 24.0 / resolution, 0, 1);
    output.colour = float4(unit(key + 4), unit(key + 5), unit(key + 6), 0.8);
    return output;
}

float4 ps_colour(Coloured input) : SV_Target
{
    return input.colour;
}

struct Particle
{
    float2 position;
    float2 velocity;
};

RWStructuredBuffer<Particle> moving : register(u0);
StructuredBuffer<Particle> resting : register(t0);

[numthreads(64, 1, 1)]
void cs_particles(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= particle_count) {
        return;
    }
    Particle p = moving[id.x];
    float t = frame / 60.0;
    float2 goal = 0.7 * float2(sin(t * 0.7 + unit(id.x) * 6.283), cos(t * 0.9 + unit(id.x + 1) * 6.283));
    p.velocity = p.velocity * 0.96 + (goal - p.position) * 0.0015;
    p.position += p.velocity;
    moving[id.x] = p;
}

Coloured vs_particle(uint id : SV_VertexID)
{
    Coloured output;
    output.position = float4(resting[id].position, 0, 1);
    output.colour = float4(0.9, unit(id), 0.2, 0.35);
    return output;
}

Texture2DArray<float4> textures : register(t1);
SamplerState wrapped : register(s0);

// Samples slices all over the resident textures: memory bandwidth.
float4 ps_textures(float4 position : SV_Position) : SV_Target
{
    float2 uv = position.xy / resolution;
    uint2 tile = uint2(position.xy) / 48;
    float3 sum = 0;
    for (uint k = 0; k < 6; k++) {
        uint slice = mix(tile.x * 31u + tile.y * 977u + k * 7919u + frame / 8) % slice_count;
        float2 scrolled = uv * (1.0 + k * 0.41) + frame * 0.0007 * (k + 1);
        sum += textures.Sample(wrapped, float3(scrolled, slice)).rgb;
    }
    return float4(sum / 6, 0.25);
}

Texture2D<float4> source : register(t2);

// A nine-tap blur mixed with its input, one direction per pass.
float4 ps_blur(float4 position : SV_Position) : SV_Target
{
    int2 pixel = int2(position.xy);
    int2 step = (pass_index & 1) ? int2(0, 2) : int2(2, 0);
    float3 sum = 0;
    for (int k = -4; k <= 4; k++) {
        sum += source.Load(int3(clamp(pixel + step * k, int2(0, 0), int2(resolution) - 1), 0)).rgb;
    }
    float3 sharp = source.Load(int3(pixel, 0)).rgb;
    return float4(lerp(sum / 9, sharp, 0.8), 1);
}

float4 ps_final(float4 position : SV_Position) : SV_Target
{
    if (uint(position.y) < marker_height) {
        uint cell = min(uint(position.x / resolution.x * CELLS), CELLS - 1);
        uint bits = cell < 32 ? cells_low >> cell : cells_high >> (cell - 32);
        return float4((bits & 1).xxx, 1);
    }
    return float4(source.Load(int3(position.xy, 0)).rgb, 1);
}
