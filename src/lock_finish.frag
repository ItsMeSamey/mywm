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
uniform float alpha;
uniform float lock_mode;
uniform vec3 theme_surface;
varying vec2 v_coords;
#ifdef DEBUG_FLAGS
uniform float tint;
#endif

void main() {
    vec3 color = texture2D(tex, v_coords).rgb;
    float luma = dot(color, vec3(0.2126,0.7152,0.0722));
    if (lock_mode > 0.5) {
        color = mix(vec3(luma), color, 0.77) * 0.26 + vec3(0.031,0.038,0.062);
    } else {
        // Real blurred content under a theme-colored surface, with enough
        // opacity for the current system foreground in either light or dark.
        color = mix(theme_surface, mix(vec3(luma), color, 1.10), 0.24);
    }
    // Static interleaved gradient noise at physical pixel spacing. No temporal flicker.
    float noise = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056,0.00583715))));
    color += (noise - 0.5) * (1.5 / 255.0);
#ifdef DEBUG_FLAGS
    color = mix(color, vec3(0.0,0.2,0.0), tint * 0.2);
#endif
    gl_FragColor = vec4(color,1.0) * alpha;
}
