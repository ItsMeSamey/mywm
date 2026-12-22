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
    // The extra row preserves the original two-texel sampling phase.
    vec2 edge=step_uv*.5;
    vec3 sum=vec3(0.0);
    vec2 uv=vec2(v_coords.x,(v_coords.y*(0.5/step_uv.y+1.)-.5)*2.*step_uv.y);
    sum += texture2D(tex,clamp(uv+vec2(-9.0,0.0)*step_uv,edge,1.-edge)).rgb*0.0160549133;
    sum += texture2D(tex,clamp(uv+vec2(-7.0,0.0)*step_uv,edge,1.-edge)).rgb*0.0436417791;
    sum += texture2D(tex,clamp(uv+vec2(-5.0,0.0)*step_uv,edge,1.-edge)).rgb*0.0923896470;
    sum += texture2D(tex,clamp(uv+vec2(-3.0,0.0)*step_uv,edge,1.-edge)).rgb*0.1523247763;
    sum += texture2D(tex,clamp(uv+vec2(-1.0,0.0)*step_uv,edge,1.-edge)).rgb*0.1955888843;
    sum += texture2D(tex,clamp(uv+vec2(1.0,0.0)*step_uv,edge,1.-edge)).rgb*0.1955888843;
    sum += texture2D(tex,clamp(uv+vec2(3.0,0.0)*step_uv,edge,1.-edge)).rgb*0.1523247763;
    sum += texture2D(tex,clamp(uv+vec2(5.0,0.0)*step_uv,edge,1.-edge)).rgb*0.0923896470;
    sum += texture2D(tex,clamp(uv+vec2(7.0,0.0)*step_uv,edge,1.-edge)).rgb*0.0436417791;
    sum += texture2D(tex,clamp(uv+vec2(9.0,0.0)*step_uv,edge,1.-edge)).rgb*0.0160549133;
#ifdef DEBUG_FLAGS
    sum = mix(sum, vec3(0.0,0.2,0.0), tint * 0.2);
#endif
    gl_FragColor = vec4(sum,1.0) * alpha;
}
