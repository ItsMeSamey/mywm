#version 100
//_DEFINES_
#ifdef EXTERNAL
#extension GL_OES_EGL_image_external : require
#endif
precision highp float;
#ifdef EXTERNAL
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform vec2 step_uv;
uniform float alpha;
uniform float locked;
varying vec2 v_coords;
#ifdef DEBUG_FLAGS
uniform float tint;
#endif

void main() {
    // Each bilinear tap spans a pair of source texels. Mirror the offsets
    // around the output center and clamp inside the outermost texel centers.
    vec2 edge = step_uv * 0.5;
    vec3 sum = vec3(0.0);
    float total = 0.0;
    for (int y = -9; y <= 9; y += 2) {
        for (int x = -9; x <= 9; x += 2) {
            vec2 offset = vec2(float(x),float(y));
            float weight = exp(-dot(offset,offset) / 32.0);
            vec2 uv = clamp(v_coords + offset * step_uv, edge, 1.0 - edge);
            sum += texture2D(tex,uv).rgb * weight;
            total += weight;
        }
    }
    vec3 color = sum / total;
    // Preserve the full range for the final lock-screen dither pass.
    if (locked < 0.5) {
        float luma = dot(color, vec3(0.2126,0.7152,0.0722));
        color = clamp(mix(vec3(luma), color, 1.25) * 0.42 + vec3(0.052,0.061,0.093), 0.0, 1.0);
    }
#ifdef DEBUG_FLAGS
    color = mix(color, vec3(0.0,0.2,0.0), tint * 0.2);
#endif
    gl_FragColor = vec4(color,1.0) * alpha;
}
