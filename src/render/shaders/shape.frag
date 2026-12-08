#version 300 es
// Everything Safyre Settings draws: page drops, beads, rings, text, icons,
// pills, and the controls (a switch bead that fills with water, a glass
// tube with a water level, colour swatches). Black, white and grey only,
// except swatches (the colour picked) and the golden glow (needs you).
// Light from the top left, as in meniscus. Output is premultiplied.
// Shapes and shading come from Safyre Files' shape shader.
precision highp float;

in vec2 v_local;
in vec2 v_uv;
in vec2 v_pos;            // logical px, origin top left
out vec4 frag;

// 0 drop, 1 bead, 2 ring, 3 text, 4 icon, 5 pill, 8 switch, 9 tube,
// 10 swatch, 11 bar
uniform int kind;
uniform vec2 shape;      // half-size of the shape (logical px)
uniform float px;        // one physical pixel in logical px
uniform float glow;      // 0..1: golden glow (needs you)
uniform float pulse;     // 0.8..1.2: the glow breathing
uniform float alpha;
uniform float strength;  // rings: how strong the line is
uniform float grey;      // text and bar colour; icons: <0 keeps the icon's own shades
uniform float selected;  // a dark ring just outside (chosen swatch, focused field)
uniform float fill;      // switch/tube: water level 0..1; pill: 0 white, 0.5 water, 1 dark
uniform vec3 color;      // swatch colour
uniform sampler2D tex;
uniform vec4 clip;       // centre and radii of an oval to fade out at (rx 0: none)

// Fade over this many px inside the clip oval's edge.
const float CLIP_FADE = 26.0;

// Signed distance (approximate, px) to the ellipse with half-size r.
float ell(vec2 p, vec2 r) {
    vec2 q = p / r;
    float k = max(length(q), 1e-4);
    vec2 g = q / (r * k);
    return (k - 1.0) / max(length(g), 1e-4);
}

// Signed distance to a box of half-size b with corners rounded by r.
float rbox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

const vec3 GLOW_RGB = vec3(0.98, 0.72, 0.18);
float halo(float d) {
    return glow * pulse * 0.75 * (1.0 - smoothstep(0.0, 22.0, d)) * step(0.0, d);
}

float picked(float d) {
    return selected * 0.72 * (1.0 - smoothstep(0.85, 0.85 + px, abs(d - 3.0)));
}

// Shadow, chosen ring and glow, outside the edge (premultiplied).
vec4 outside(float d, float shadow, float cover) {
    vec4 dark = vec4(0.0, 0.0, 0.0, max(shadow, picked(d)));
    vec4 light = vec4(GLOW_RGB, 1.0) * halo(d);
    return (light + dark * (1.0 - light.a)) * (1.0 - cover);
}

const vec2 FAR = vec2(0.5446, 0.8387); // normalize(0.55, 0.85)

// A white water drop (a page bead on the home ring).
vec4 drop(vec2 p) {
    float d = ell(p, shape);
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float k = clamp(shape.y / 50.0, 0.25, 1.0);
    float small = 1.0 - k;
    float ds = ell(p - vec2(0.0, shape.y * 0.08 + 3.0 * k), shape);
    float shadow = (0.16 + 0.10 * small) * (1.0 - smoothstep(-6.0 * k, 12.0 * k, ds));

    vec2 q = p / shape;
    float r = length(q);
    float shade = 0.995 - (0.08 + 0.10 * small) * smoothstep(0.55 - 0.35 * small, 1.0, r)
        - 0.22 * smoothstep(0.88 - 0.3 * small, 1.0, r);
    float far = clamp(dot(normalize(q + 1e-5), FAR), 0.0, 1.0);
    shade += 0.14 * far * smoothstep(0.7 - 0.2 * small, 1.0, r);
    float spec = 1.0 - smoothstep(0.0, 0.2, length((q - vec2(-0.40, -0.50)) * vec2(1.0, 1.4)));
    shade = mix(shade, 1.0, spec * 0.95);
    float caustic = 1.0 - smoothstep(0.0, 0.28, length((q - vec2(0.34, 0.56)) * vec2(1.0, 1.8)));
    shade = mix(shade, 1.0, caustic * 0.45);
    float line = 0.32 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    shade *= 1.0 - line;

    vec4 body = vec4(vec3(clamp(shade, 0.0, 1.0)), 1.0) * cover;
    return body + outside(d, shadow, cover);
}

// Dark glass (a small action bead).
vec4 bead(vec2 p) {
    float radius = shape.x;
    float d = length(p) - radius;
    float ds = length(p - vec2(0.0, radius * 0.35)) - radius;
    float shadow = 0.28 * (1.0 - smoothstep(-radius * 0.3, radius * 0.9, ds));

    vec2 q = p / radius;
    float l = length(q);
    float through = clamp(dot(q, FAR), 0.0, 1.0);
    float shade = 0.10 + 0.22 * smoothstep(0.35, 1.0, l);
    shade *= 1.0 - 0.6 * pow(through, 1.5);
    float line = 0.40 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    float a = clamp(shade + line, 0.0, 1.0);
    float spot = 1.0 - smoothstep(0.0, 0.30, length(q - vec2(-0.35, -0.42)));
    vec4 glass = vec4(vec3(0.35 * a), a);
    glass = mix(glass, vec4(1.0), spot * 0.85);

    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    return glass * cover + outside(d, shadow, cover);
}

// A pill: white (fill 0), water-filled (0.5, a chosen option) or dark
// (1, a button).
vec4 pill(vec2 p) {
    float r = min(shape.y, 19.0);
    float d = rbox(p, shape, r);
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float ds = rbox(p - vec2(0.0, 2.5), shape, r);
    float shadow = 0.12 * (1.0 - smoothstep(-4.0, 10.0, ds));
    float edge = 1.0 - smoothstep(0.0, px, -d - 0.5 * px);
    float t = p.y / shape.y; // -1 top .. 1 bottom
    float light = 0.995 - 0.012 * t;
    float water = 0.80 - 0.06 * t;
    float dark = 0.22 - 0.05 * t;
    float base = fill < 0.75 ? mix(light, water, fill * 2.0) : mix(water, dark, (fill - 0.5) * 2.0);
    // A bright band along the top, like light on glass.
    float band = (1.0 - smoothstep(0.0, 4.0, d + shape.y * 2.0 - 3.0 + p.y + shape.y)) * 0.0;
    float sheen = (1.0 - smoothstep(-0.95, -0.55, t)) * (fill > 0.25 ? 0.10 : 0.0);
    float g = clamp(base + sheen + band, 0.0, 1.0);
    g *= 1.0 - (0.20 + 0.25 * fill) * edge;
    vec4 body = vec4(vec3(g), 1.0) * cover;
    return body + outside(d, shadow, cover);
}

// A clear glass bead holding water up to `fill` (an on switch is full).
vec4 switchbead(vec2 p) {
    float r = shape.x;
    float d = length(p) - r;
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float ds = length(p - vec2(0.0, r * 0.25)) - r;
    float shadow = 0.18 * (1.0 - smoothstep(-r * 0.3, r * 0.8, ds));
    vec2 q = p / r;
    float l = length(q);
    float shade = 0.99 - 0.07 * smoothstep(0.5, 1.0, l) - 0.16 * smoothstep(0.86, 1.0, l);
    if (fill > 0.001) {
        float level = 1.0 - 2.0 * fill;               // +y down
        float partial = step(fill, 0.999);
        float surf = level + 0.12 * q.x * q.x * partial; // creeps up the wall
        float under = (q.y - surf) * r;               // px below the surface
        float wet = clamp(under / px + 0.5, 0.0, 1.0);
        float depth = clamp((q.y - surf) / max(1.0 - surf, 0.1), 0.0, 1.0);
        float water = 0.46 - 0.10 * depth - 0.12 * smoothstep(0.7, 1.0, l);
        water += 0.18 * (1.0 - smoothstep(0.0, 0.45, length((q - vec2(0.30, 0.55)) * vec2(1.0, 1.6))));
        shade = mix(shade, water, wet);
        float line = (1.0 - smoothstep(0.0, 1.4 * px, abs(under))) * partial;
        shade = mix(shade, 1.0, line * 0.8);
    }
    float spec = 1.0 - smoothstep(0.0, 0.26, length((q - vec2(-0.38, -0.46)) * vec2(1.0, 1.3)));
    shade = mix(shade, 1.0, spec * 0.9);
    float rim = 0.38 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    shade *= 1.0 - rim;
    return vec4(vec3(clamp(shade, 0.0, 1.0)), 1.0) * cover + outside(d, shadow, cover);
}

// A glass tube lying down, water filling it from the left to `fill`.
vec4 tube(vec2 p) {
    float r = shape.y;
    float d = rbox(p, shape, r);
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float ds = rbox(p - vec2(0.0, 2.0), shape, r);
    float shadow = 0.10 * (1.0 - smoothstep(-3.0, 8.0, ds));
    float t = p.y / r; // -1 top .. 1 bottom
    float shade = 0.975 - 0.06 * smoothstep(0.3, 1.0, abs(t));
    float level = -shape.x + 2.0 * shape.x * fill;
    // The surface stands up across the tube, bulging a little.
    float surf = level - 0.25 * r * t * t * step(0.001, fill) * step(fill, 0.999);
    float under = surf - p.x;                    // px inside the water
    float wet = clamp(under / px + 0.5, 0.0, 1.0) * step(0.001, fill);
    float water = 0.50 - 0.10 * t - 0.10 * smoothstep(0.5, 1.0, abs(t));
    shade = mix(shade, water, wet);
    // Light along the top of the glass.
    shade = mix(shade, 1.0, 0.55 * (1.0 - smoothstep(-0.85, -0.45, t)));
    float rim = 0.36 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    shade *= 1.0 - rim;
    return vec4(vec3(clamp(shade, 0.0, 1.0)), 1.0) * cover + outside(d, shadow, cover);
}

// A disc of colour, glassy.
vec4 swatch(vec2 p) {
    float r = shape.x;
    float d = length(p) - r;
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    float ds = length(p - vec2(0.0, r * 0.25)) - r;
    float shadow = 0.18 * (1.0 - smoothstep(-r * 0.3, r * 0.8, ds));
    vec2 q = p / r;
    float l = length(q);
    vec3 c = color * (1.0 - 0.12 * smoothstep(0.6, 1.0, l));
    float spec = 1.0 - smoothstep(0.0, 0.26, length((q - vec2(-0.38, -0.46)) * vec2(1.0, 1.3)));
    c = mix(c, vec3(1.0), spec * 0.7);
    float rim = 0.30 * (1.0 - smoothstep(0.0, px, -d - 0.5 * px));
    c *= 1.0 - rim;
    return vec4(c, 1.0) * cover + outside(d, shadow, cover);
}

vec4 ring(vec2 p) {
    float d = abs(ell(p, shape));
    float w = 0.75 * strength;
    float a = 0.22 * (1.0 - smoothstep(w, w + px, d));
    return vec4(0.0, 0.0, 0.0, a);
}

vec4 bar(vec2 p) {
    float d = rbox(p, shape, min(shape.x, shape.y));
    float cover = clamp(0.5 - d / px, 0.0, 1.0);
    return vec4(vec3(grey), 1.0) * cover;
}

void main() {
    vec4 c;
    if (kind == 0) {
        c = drop(v_local);
    } else if (kind == 1) {
        c = bead(v_local);
    } else if (kind == 2) {
        c = ring(v_local);
    } else if (kind == 5) {
        c = pill(v_local);
    } else if (kind == 8) {
        c = switchbead(v_local);
    } else if (kind == 9) {
        c = tube(v_local);
    } else if (kind == 10) {
        c = swatch(v_local);
    } else if (kind == 11) {
        c = bar(v_local);
    } else if (kind == 3) {
        float a = texture(tex, v_uv).a;
        c = vec4(vec3(grey), 1.0) * a;
    } else {
        vec4 t = texture(tex, v_uv);
        if (grey >= 0.0) {
            // A symbolic icon: its shape, in this grey.
            c = vec4(vec3(grey), 1.0) * t.a;
        } else {
            float lum = dot(t.rgb, vec3(0.299, 0.587, 0.114));
            c = vec4(vec3(lum), t.a) * 0.9;
        }
    }
    if (clip.z > 0.0) {
        float d = ell(v_pos - clip.xy, clip.zw);
        c *= 1.0 - smoothstep(-CLIP_FADE, 0.0, d);
    }
    frag = c * alpha;
}
