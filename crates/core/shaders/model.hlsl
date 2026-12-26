static const uint FLAG_BASE = 1;
static const uint FLAG_SURFACE = 2;
static const uint FLAG_NORMAL = 4;
static const uint FLAG_OCCLUSION = 8;
static const uint FLAG_EMISSIVE = 16;
static const uint FLAG_UNLIT = 32;
static const uint FLAG_SPECULAR_GLOSSINESS = 64;
static const uint FLAG_MASK = 128;
static const uint FLAG_BLEND = 256;
static const uint FLAG_PAIRED = 512;
static const uint PART_SOLID = 1;
static const uint PART_CLEAR = 2;
static const float PI = 3.14159265;

struct Light {
  float4 rows[3];
  float4 towards;
  float4 color;
};

cbuffer Frame : register(b0) {
  float4x4 viewProjection;
  float3 eye;
  uint lightCount;
  float3 center;
  float radius;
  float2 shadowSpin;
  float shadowTexel;
  float environmentMips;
  float floorHeight;
  float floorStrength;
  uint occluderCount;
  float groundSpan;
  float4 wireColor;
  float4 guiLights[2];
  float guiAmbient;
  uint gui;
  float2 guiPadding;
  Light lights[64];
  Light occluders[64];
};

cbuffer Object : register(b1) {
  float4x4 world;
  float4x4 worldNormal;
  uint firstJoint;
  uint flatLines;
  uint part;
  uint grounded;
};

cbuffer Material : register(b2) {
  float4 baseColor;
  float3 emissive;
  float metallic;
  float3 f0;
  float roughness;
  float normalScale;
  float occlusionStrength;
  float cutoff;
  float specularStrength;
  float clearcoat;
  float clearcoatRoughness;
  float transmission;
  uint flags;
  uint4 secondUv;
  uint emissiveSecondUv;
  float4 uvRows[10];
  float2 nextFrame;
  float frameBlend;
};

cbuffer Shadow : register(b3) {
  float4x4 shadowProjection;
};

cbuffer Screen : register(b4) {
  float4 innerColor;
  float4 outerColor;
  float2 screen;
};

cbuffer Ground : register(b5) {
  float2 groundStep;
  float groundHeight;
  float groundTexel;
  float groundSpread;
};

cbuffer Painting : register(b6) {
  float4 paintingPlace;
  uint4 paintingFrom;
  uint4 paintingTo;
  float paintingBlend;
};

Texture2DArray baseMap : register(t0);
Texture2DArray surfaceMap : register(t1);
Texture2DArray normalMap : register(t2);
Texture2DArray occlusionMap : register(t3);
Texture2DArray emissiveMap : register(t4);
TextureCube<float3> environment : register(t5);
Texture2DArray<float> shadows : register(t6);
Texture2D<float4> image : register(t7);
StructuredBuffer<float4x4> joints : register(t8);
Texture2DMS<float4, 4> drawing : register(t13);
Texture2D<float> groundLow : register(t9);
Texture2D<float> groundHigh : register(t10);
Texture2D<float4> groundNear : register(t11);
Texture2D<float4> groundFar : register(t12);

SamplerState baseSampler : register(s0);
SamplerState surfaceSampler : register(s1);
SamplerState normalSampler : register(s2);
SamplerState occlusionSampler : register(s3);
SamplerState emissiveSampler : register(s4);
SamplerState smoothSampler : register(s5);

struct VertexIn {
  float3 position : POSITION;
  uint normal : NORMAL;
  uint tangent : TANGENT;
  float2 uv0 : TEXCOORD0;
  float2 uv1 : TEXCOORD1;
  float4 color : COLOR;
};

struct SkinIn {
  uint4 joints : JOINTS;
  float4 weights : WEIGHTS;
};

struct Surface {
  float4 clip : SV_Position;
  float3 position : POSITION;
  float3 normal : NORMAL;
  float4 tangent : TANGENT;
  centroid float4 uv : TEXCOORD0;
  float4 color : COLOR;
};

struct Caster {
  float4 clip : SV_Position;
  float4 uv : TEXCOORD0;
  float alpha : ALPHA;
};

float4x4 skinMatrix(SkinIn skin) {
  float4x4 total = joints[firstJoint + skin.joints.x] * skin.weights.x;
  total += joints[firstJoint + skin.joints.y] * skin.weights.y;
  total += joints[firstJoint + skin.joints.z] * skin.weights.z;
  total += joints[firstJoint + skin.joints.w] * skin.weights.w;
  return total;
}

float3x3 cofactor(float3x3 m) {
  float3x3 c = float3x3(cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1]));
  return determinant(m) < 0 ? -c : c;
}

// packed by geometry.rs
float4 unpackDirection(uint packed) {
  uint kind = packed >> 30;
  if (kind == 0) return 0;
  float2 at = float2(packed & 0x7fff, packed >> 15 & 0x7fff) / 16383.0 - 1;
  float deep = 1 - abs(at.x) - abs(at.y);
  float fold = max(-deep, 0);
  at -= at >= 0 ? fold : -fold;
  return float4(normalize(float3(at, deep)), kind == 1 ? 1 : kind == 2 ? -1 : 2);
}

Surface place(VertexIn input, float4x4 matrixWorld, float3x3 matrixNormal) {
  Surface output;
  precise float4 position = mul(matrixWorld, float4(input.position, 1));
  precise float4 clip = mul(viewProjection, float4(position.xyz, 1));
  output.clip = clip;
  output.position = position.xyz;
  output.normal = mul(matrixNormal, unpackDirection(input.normal).xyz);
  float4 tangent = unpackDirection(input.tangent);
  output.tangent = float4(mul((float3x3)matrixWorld, tangent.xyz), tangent.w);
  output.uv = float4(input.uv0, input.uv1);
  output.color = input.color;
  return output;
}

Surface vs_model(VertexIn input) {
  return place(input, world, (float3x3)worldNormal);
}

Surface vs_model_skinned(VertexIn input, SkinIn skin) {
  float4x4 posed = skinMatrix(skin);
  return place(input, posed, cofactor((float3x3)posed));
}

Caster vs_shadow(VertexIn input) {
  Caster output;
  output.clip = mul(shadowProjection, mul(world, float4(input.position, 1)));
  output.uv = float4(input.uv0, input.uv1);
  output.alpha = input.color.a;
  return output;
}

Caster vs_shadow_skinned(VertexIn input, SkinIn skin) {
  Caster output;
  output.clip = mul(shadowProjection, mul(skinMatrix(skin), float4(input.position, 1)));
  output.uv = float4(input.uv0, input.uv1);
  output.alpha = input.color.a;
  return output;
}

float2 pickUv(float4 uv, uint slot, uint second) {
  float3 at = float3(second ? uv.zw : uv.xy, 1);
  return float2(dot(uvRows[slot * 2].xyz, at), dot(uvRows[slot * 2 + 1].xyz, at));
}

float3 toSrgb(float3 c) {
  return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055;
}

float3 toLinear(float3 c) {
  return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4);
}

float4 baseAt(float4 uv) {
  if (!(flags & FLAG_BASE)) return baseColor;
  float2 at = pickUv(uv, 0, secondUv.x);
  float4 color = baseMap.Sample(baseSampler, float3(at, 0));
  if (frameBlend > 0) {
    float4 next = baseMap.Sample(baseSampler, float3(at + nextFrame, 0));
    color = lerp(float4(toSrgb(color.rgb), color.a), float4(toSrgb(next.rgb), next.a), frameBlend);
    color.rgb = toLinear(color.rgb);
  }
  return baseColor * color;
}

void ps_shadow(Caster input) {
  float alpha = baseAt(input.uv).a * input.alpha;
  clip(alpha - (flags & FLAG_MASK ? cutoff : 0.5));
}

void ps_cutout(Surface input) {
  clip(baseAt(input.uv).a * input.color.a - cutoff);
}

struct WirePoint {
  float4 clip : SV_Position;
  noperspective float3 corner : CORNER;
};

[maxvertexcount(3)]
void gs_wire(triangle Surface input[3], inout TriangleStream<WirePoint> stream) {
  float3 corners[3] = { float3(1, 0, 0), float3(0, 1, 0), float3(0, 0, 1) };
  [unroll]
  for (uint i = 0; i < 3; i++) {
    WirePoint output;
    output.clip = input[i].clip;
    output.corner = corners[i];
    stream.Append(output);
  }
}

float4 ps_wire(WirePoint input) : SV_Target {
  float3 dx = ddx(input.corner), dy = ddy(input.corner);
  float3 step = max(sqrt(dx * dx + dy * dy), 1e-6);
  float3 stroke = saturate(1 - input.corner / step);
  float alpha = max(stroke.x, max(stroke.y, stroke.z));
  clip(alpha - 0.004);
  return float4(wireColor.rgb * alpha, alpha);
}

float noise(float2 at) {
  return frac(52.9829189 * frac(dot(at, float2(0.06711056, 0.00583715))));
}


float2 disk(uint k, uint count, float turn, float shift) {
  float angle = k * 2.39996323 + turn;
  return float2(cos(angle), sin(angle)) * sqrt(frac((k + shift) / count));
}

static const float OCCLUSION_STRENGTH = 1.0;
static const float OCCLUSION_RANGE = 0.2;
static const uint OCCLUSION_TAPS = 6;
static const float GROUND_STRENGTH = 0.45;
static const float LIGHT_FROM_BELOW = 0.24;

float groundOpen(float3 position) {
  float2 uv = float2(0.5 + (position.x - center.x) / (2 * groundSpan), 0.5 - (position.z - center.z) / (2 * groundSpan));
  float4 open = (1 - groundNear.SampleLevel(smoothSampler, uv, 0)) * (1 - groundFar.SampleLevel(smoothSampler, uv, 0));
  return open.x * open.y * open.z * open.w;
}

float lit(uint i, float3 position, float3 dx, float3 dy, float2 pixel) {
  Light view = occluders[i];
  float4 at = float4(position, 1);
  float3 place = float3(dot(view.rows[0], at), dot(view.rows[1], at), dot(view.rows[2], at));
  float3x3 axes = float3x3(view.rows[0].xyz, view.rows[1].xyz, view.rows[2].xyz);
  float3 px = mul(axes, dx), py = mul(axes, dy);
  float area = px.x * py.y - px.y * py.x;
  float2 slope = abs(area) > 1e-12 ? float2(py.y * px.z - px.y * py.z, px.x * py.z - py.x * px.z) / area : 0;
  slope /= max(1, length(slope) / 4);
  float texel = shadowTexel * 0.5 / radius;
  float range = OCCLUSION_RANGE * 0.5;
  float bias = texel * (2 + length(slope));
  float blur = max(range * view.towards.w, texel * 1.5);
  float turn = noise(pixel) * 6.2831853 + shadowSpin.x + i * 1.618034;
  float shift = frac(noise(pixel.yx + 17.0) + shadowSpin.y);
  float blocked = 0;
  [unroll] for (uint s = 0; s < OCCLUSION_TAPS; s++) {
    float2 offset = disk(s, OCCLUSION_TAPS, turn, shift) * blur;
    float4 gap = place.z + dot(slope, offset) - shadows.Gather(smoothSampler, float3(place.xy + offset, i));
    float4 fade = saturate(1 - (gap - bias) / range);
    blocked += dot((gap > bias) * fade * fade, 0.25);
  }
  return 1 - blocked / OCCLUSION_TAPS;
}

float3 neutral(float3 color, float dielectric) {
  const float start = 0.8 - 0.04;
  const float desaturation = 0.15;
  float low = min(color.r, min(color.g, color.b));
  float offset = low < 0.08 ? low - 6.25 * low * low : 0.04;
  color -= offset * dielectric;
  float peak = max(color.r, max(color.g, color.b));
  if (peak < start) return color;
  float d = 1 - start;
  float squeezed = 1 - d * d / (peak + d - start);
  color *= squeezed / peak;
  float g = 1 - 1 / (desaturation * (peak - squeezed) + 1);
  return lerp(color, squeezed, g);
}

float2 environmentScale(float facing, float rough) {
  float4 r = rough * float4(-1, -0.0275, -0.572, 0.022) + float4(1, 0.0425, 1.04, -0.04);
  float a = min(r.x * r.x, exp2(-9.28 * facing)) * r.x + r.y;
  return float2(-1.04, 1.04) * a + r.zw;
}

float3 mapNormal(Surface input, float3 normal, float3 position) {
  float2 uv = pickUv(input.uv, 2, secondUv.z);
  float3 bump = normalMap.Sample(normalSampler, float3(uv, 0)).xyz * 2 - 1;
  bump.xy *= normalScale;
  float3 side, above;
  if (input.tangent.w != 0 && dot(input.tangent.xyz, input.tangent.xyz) > 0) {
    side = normalize(input.tangent.xyz - normal * dot(normal, input.tangent.xyz));
    above = cross(normal, side) * input.tangent.w;
  } else {
    float3 dx = ddx(position), dy = ddy(position);
    float2 ux = ddx(uv), uy = ddy(uv);
    float3 px = cross(dy, normal), py = cross(normal, dx);
    float turn = dot(dx, px) < 0 ? -1 : 1;
    float3 t = (px * ux.x + py * uy.x) * turn;
    float3 b = (px * ux.y + py * uy.y) * turn;
    float size = max(dot(t, t), dot(b, b));
    if (size < 1e-20) return normal;
    side = t * rsqrt(size);
    above = -b * rsqrt(size);
  }
  float3 mapped = side * bump.x + above * bump.y + normal * bump.z;
  return dot(mapped, mapped) > 1e-8 ? normalize(mapped) : normal;
}

float4 ps_model(Surface input, bool front : SV_IsFrontFace) : SV_Target {
  float4 base = baseAt(input.uv) * input.color;
  if (flags & FLAG_MASK) {
    clip(base.a - cutoff);
    base.a = 1;
  } else if (!(flags & FLAG_BLEND)) {
    base.a = 1;
  } else if (part == PART_SOLID) {
    clip(base.a - cutoff);
    base.a = 1;
  } else if (part == PART_CLEAR) {
    clip(base.a < cutoff ? 1 : -1);
  }
  float3 glow = emissive;
  if (flags & FLAG_EMISSIVE) glow *= emissiveMap.Sample(emissiveSampler, float3(pickUv(input.uv, 4, emissiveSecondUv), 0)).rgb;
  if ((flags & FLAG_UNLIT) || flatLines) return float4(saturate(base.rgb + glow) * base.a, base.a);
  if (gui) {
    float3 n = dot(input.normal, input.normal) > 1e-12 ? normalize(input.normal) : float3(0, 0, 1);
    float light;
    if (gui == 2) {
      float3 n2 = n * n;
      light = n2.y * (n.y >= 0 ? 1 : 0.5) + n2.z * 0.8 + n2.x * 0.6;
    } else {
      n *= front ? 1 : -1;
      light = min(1, guiAmbient + guiLights[0].w * saturate(dot(n, guiLights[0].xyz)) + guiLights[1].w * saturate(dot(n, guiLights[1].xyz)));
    }
    float3 color = toLinear(toSrgb(saturate(base.rgb)) * light) + glow;
    return float4(color * base.a, base.a);
  }

  float3 view = normalize(eye - input.position);
  float3 flatNormal = cross(ddx(input.position), ddy(input.position));
  flatNormal *= dot(flatNormal, view) < 0 ? -1 : 1;
  flatNormal = dot(flatNormal, flatNormal) > 0 ? normalize(flatNormal) : view;
  float3 normal = dot(input.normal, input.normal) > 1e-12 ? normalize(input.normal) * (front ? 1 : -1) : flatNormal;
  float3 smoothNormal = normal;
  if (flags & FLAG_NORMAL) normal = mapNormal(input, normal, input.position);

  float3 diffuse, reflectance;
  float rough;
  float edge = specularStrength;
  float dielectric = 1;
  if (flags & FLAG_SPECULAR_GLOSSINESS) {
    float4 surface = flags & FLAG_SURFACE ? surfaceMap.Sample(surfaceSampler, float3(pickUv(input.uv, 1, secondUv.y), 0)) : 1;
    reflectance = f0 * surface.rgb;
    diffuse = base.rgb * (1 - max(reflectance.r, max(reflectance.g, reflectance.b)));
    rough = 1 - roughness * surface.a;
  } else {
    float4 texel = flags & FLAG_SURFACE ? surfaceMap.Sample(surfaceSampler, float3(pickUv(input.uv, 1, secondUv.y), 0)) : 1;
    float2 surface = flags & FLAG_PAIRED ? texel.rg : texel.gb;
    float metal = saturate(metallic * surface.y);
    rough = roughness * surface.x;
    diffuse = base.rgb * (1 - metal);
    reflectance = lerp(f0 * specularStrength, base.rgb, metal);
    edge = lerp(specularStrength, 1, metal);
    dielectric = 1 - metal;
  }
  float3 litNormal = input.tangent.w > 1.5 ? normalize(input.tangent.xyz) : normal;
  float3 bend = fwidth(normal);
  rough = saturate(sqrt(sqrt(saturate(pow(max(rough, 0.03), 4) + min(dot(bend, bend) * 0.25, 0.18)))));

  float facing = saturate(abs(dot(normal, view)) + 1e-4);
  float3 mirror = reflect(-view, normal);
  mirror = normalize(lerp(mirror, normal, rough * rough * 0.5));
  float lobe = clamp(2 / (rough * rough * rough * rough + 1e-3), 2, 48);
  float3 from = input.position + (smoothNormal * 1.6 + view * 0.4) * shadowTexel;
  float3 dx = ddx(input.position), dy = ddy(input.position);

  float3 open = LIGHT_FROM_BELOW * saturate(-litNormal.y);
  [loop] for (uint i = 0; i < lightCount; i++) {
    open += lights[i].color.rgb * saturate(dot(litNormal, lights[i].towards.xyz));
  }
  float glossOpen = 1e-3, glossReached = 1e-3, wideOpen = 1e-4, wideReached = 1e-4;
  [loop] for (uint j = 0; j < occluderCount; j++) {
    float3 towards = occluders[j].towards.xyz;
    float amount = saturate(dot(normal, towards));
    if (amount <= 0) continue;
    float seen = dot(smoothNormal, towards) > -0.05 ? lit(j, from, dx, dy, input.clip.xy) : 0;
    wideOpen += amount;
    wideReached += amount * seen;
    float gloss = exp2((dot(mirror, towards) - 1) * lobe);
    glossOpen += gloss;
    glossReached += gloss * seen;
  }
  float wide = wideReached / wideOpen;
  wide *= sqrt(wide);
  float glossy = glossReached / glossOpen;

  float occlusion = 1;
  if (flags & FLAG_OCCLUSION) occlusion = lerp(1, occlusionMap.Sample(occlusionSampler, float3(pickUv(input.uv, 3, secondUv.w), 0)).r, occlusionStrength);
  if (grounded) occlusion *= lerp(1, groundOpen(input.position), GROUND_STRENGTH);
  float3 share = lerp(1, wide, OCCLUSION_STRENGTH) * occlusion;
  float3 bounced = max(share, ((share * (2.0404 * diffuse - 0.3324) + (-4.7951 * diffuse + 0.6417)) * share + (2.7552 * diffuse + 0.6903)) * share);
  float3 shaded = diffuse * open * bounced;

  float2 scale = environmentScale(facing, rough);
  float3 single = reflectance * scale.x + edge * scale.y;
  float whole = scale.x + scale.y;
  float3 boost = 1 + reflectance * (1 / max(whole, 0.05) - 1);
  float shade = lerp(1, glossy, 0.92) * saturate(pow(facing + occlusion, exp2(-16 * rough - 1)) - 1 + occlusion);
  float3 gloss = environment.SampleLevel(smoothSampler, mirror, rough * (environmentMips - 1)) * single * boost * shade;

  float solid = 1 - transmission * (flags & FLAG_SPECULAR_GLOSSINESS ? 1 : 1 - saturate(metallic));
  float3 color = shaded * (1 - saturate(max(single.r, max(single.g, single.b)))) * solid + gloss;
  if (clearcoat > 0) {
    float coatFacing = saturate(abs(dot(smoothNormal, view)) + 1e-4);
    float fresnel = (0.04 + 0.96 * pow(1 - coatFacing, 5)) * clearcoat;
    float3 coat = environment.SampleLevel(smoothSampler, reflect(-view, smoothNormal), clearcoatRoughness * (environmentMips - 1));
    color = color * (1 - fresnel) + coat * fresnel * shade;
  }
  color = neutral(color + glow, dielectric);
  float cover = lerp(1 - dot(base.rgb, float3(0.2126, 0.7152, 0.0722)) * 0.92, 1, solid);
  return float4(color * base.a, cover * base.a);
}

struct Floor {
  float4 clip : SV_Position;
  float3 position : POSITION;
};

Floor vs_floor(uint id : SV_VertexID) {
  float2 corner = float2(id & 1, id >> 1) * 2 - 1;
  Floor output;
  output.position = float3(center.x + corner.x * radius * 3, floorHeight, center.z + corner.y * radius * 3);
  output.clip = mul(viewProjection, float4(output.position, 1));
  return output;
}

float4 ps_floor(Floor input) : SV_Target {
  float away = length(input.position.xz - center.xz) / radius;
  float dark = (1 - groundOpen(input.position)) * smoothstep(2.8, 0.9, away) * floorStrength;
  return float4(0, 0, 0, dark);
}

struct Bands {
  float4 near : SV_Target0;
  float4 far : SV_Target1;
};

float bandOf(float depth) {
  return log2(max(depth, 1e-6)) + 8;
}

float4 bandSigmas(uint first) {
  float4 heights = groundHeight * exp2(float4(first, first + 1, first + 2, first + 3) + 0.5 - 8);
  return heights * groundSpread / groundTexel + 1;
}

Bands ps_bands(float4 at : SV_Position) {
  int3 p = int3(at.xy, 0);
  float low = groundLow.Load(p), high = groundHigh.Load(p);
  Bands output;
  output.near = 0;
  output.far = 0;
  if (low >= 1) return output;
  float from = max(bandOf(low), 0), to = clamp(bandOf(high), from, 8);
  float middle = (from + to) * 0.5;
  from = min(from, middle - 0.5);
  to = max(to, middle + 0.5);
  float4 starts = float4(0, 1, 2, 3);
  output.near = saturate(min(to, starts + 1) - max(from, float4(-100, 1, 2, 3)));
  output.far = saturate(min(to, starts + 5) - max(from, starts + 4));
  return output;
}

Bands ps_blur(float4 at : SV_Position) {
  float4 nearSigma = bandSigmas(0), farSigma = bandSigmas(4);
  int reach = (int)ceil(3 * farSigma.w);
  float4 nearSum = 0, farSum = 0, nearWeight = 0, farWeight = 0;
  [loop] for (int i = -reach; i <= reach; i++) {
    int3 p = int3(int2(at.xy) + int2(groundStep) * i, 0);
    float4 nearKernel = exp(-i * i / (2 * nearSigma * nearSigma));
    float4 farKernel = exp(-i * i / (2 * farSigma * farSigma));
    nearSum += groundNear.Load(p) * nearKernel;
    farSum += groundFar.Load(p) * farKernel;
    nearWeight += nearKernel;
    farWeight += farKernel;
  }
  Bands output;
  output.near = nearSum / nearWeight;
  output.far = farSum / farWeight;
  return output;
}

float4 vs_screen(uint id : SV_VertexID) : SV_Position {
  return float4(float2((id << 1) & 2, id & 2) * float2(2, -2) + float2(-1, 1), 0, 1);
}

float4 ps_average(float4 at : SV_Position) : SV_Target {
  int2 p = int2(at.xy);
  return (drawing.Load(p, 0) + drawing.Load(p, 1) + drawing.Load(p, 2) + drawing.Load(p, 3)) / 4;
}

float4 paintingTexel(int2 at) {
  float4 color = image.Load(int3(at + paintingFrom.xy, 0));
  if (paintingBlend > 0) color = lerp(color, image.Load(int3(at + paintingTo.xy, 0)), paintingBlend);
  return float4(toLinear(color.rgb) * color.a, color.a);
}

float4 ps_picture(float4 at : SV_Position) : SV_Target {
  float2 scale = paintingFrom.zw / paintingPlace.zw;
  float2 low = clamp((at.xy - 0.5 - paintingPlace.xy) * scale, 0, paintingFrom.zw);
  float2 high = clamp((at.xy + 0.5 - paintingPlace.xy) * scale, 0, paintingFrom.zw);
  int2 first = int2(floor(low)), last = int2(ceil(high));
  float4 sum = 0;
  [loop] for (int y = first.y; y < last.y; y++) {
    [loop] for (int x = first.x; x < last.x; x++) {
      float2 share = min(high, float2(x + 1, y + 1)) - max(low, float2(x, y));
      sum += paintingTexel(int2(x, y)) * share.x * share.y;
    }
  }
  return sum / (scale.x * scale.y);
}

float3 encode(float3 color) {
  color = saturate(color);
  return lerp(1.055 * pow(max(color, 1e-6), 1 / 2.4) - 0.055, color * 12.92, step(color, 0.0031308));
}

float4 ps_present(float4 at : SV_Position) : SV_Target {
  float4 color = image.Load(int3(at.xy, 0));
  float2 from = (at.xy / screen - float2(0.5, 0.45)) * float2(min(screen.x / screen.y, 1.6), 1);
  float3 behind = lerp(innerColor.rgb, outerColor.rgb, smoothstep(0, 1, length(from) * 1.15));
  float3 mixed = encode(color.rgb + behind * saturate(1 - color.a));
  return float4(mixed + (noise(at.xy) - 0.5) / 255, 1);
}

float4 ps_raw(float4 at : SV_Position) : SV_Target {
  float4 color = image.Load(int3(at.xy, 0));
  float3 straight = color.a > 0 ? color.rgb / color.a : 0;
  return float4(encode(straight), color.a);
}
