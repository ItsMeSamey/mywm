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

varying vec2 v_coords;
#ifdef DEBUG_FLAGS
uniform float tint;
#endif

void main() {
    // Omit only the 12 negligible corner taps (0.664% of Gaussian mass).
    // Renormalized weights are constant, and edge sampling stays clamped.
    vec2 edge = step_uv * 0.5;
    vec3 sum = vec3(0.0);
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,-9.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,-9.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,-9.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,-9.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,-9.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,-9.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0019173290;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,-7.0)*step_uv,edge,1.-edge)).rgb*0.0019173290;
    sum += texture2D(tex,clamp(v_coords+vec2(-9.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(9.0,-5.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    sum += texture2D(tex,clamp(v_coords+vec2(-9.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0233578486;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0233578486;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(9.0,-3.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(-9.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0385105818;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0385105818;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(9.0,-1.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(-9.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0385105818;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0385105818;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(9.0,1.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(-9.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0233578486;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0299920712;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0233578486;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(9.0,3.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(-9.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0181911108;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0141672513;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(9.0,5.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    sum += texture2D(tex,clamp(v_coords+vec2(-7.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0019173290;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0085928723;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0066921357;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0040589855;
    sum += texture2D(tex,clamp(v_coords+vec2(7.0,7.0)*step_uv,edge,1.-edge)).rgb*0.0019173290;
    sum += texture2D(tex,clamp(v_coords+vec2(-5.0,9.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    sum += texture2D(tex,clamp(v_coords+vec2(-3.0,9.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(-1.0,9.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(1.0,9.0)*step_uv,edge,1.-edge)).rgb*0.0031611411;
    sum += texture2D(tex,clamp(v_coords+vec2(3.0,9.0)*step_uv,edge,1.-edge)).rgb*0.0024618991;
    sum += texture2D(tex,clamp(v_coords+vec2(5.0,9.0)*step_uv,edge,1.-edge)).rgb*0.0014932173;
    vec3 color = sum;
#ifdef DEBUG_FLAGS
    color = mix(color, vec3(0.0,0.2,0.0), tint * 0.2);
#endif
    gl_FragColor = vec4(color,1.0) * alpha;
}
