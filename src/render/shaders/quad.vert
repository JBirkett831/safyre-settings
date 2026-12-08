#version 300 es
// One quad per item. `corner` runs -1..1; positions are logical pixels with
// the origin top left.
precision highp float;

in vec2 corner;
uniform vec2 screen;
uniform vec2 center;
uniform vec2 half_quad;

out vec2 v_local;
out vec2 v_uv;
out vec2 v_pos;

void main() {
    v_local = corner * half_quad;
    v_uv = corner * 0.5 + 0.5;
    vec2 pos = center + v_local;
    v_pos = pos;
    vec2 ndc = pos / screen * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
