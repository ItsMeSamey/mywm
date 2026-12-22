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
    // Each bilinear fetch combines two adjacent Gaussian weights.
    vec2 edge=step_uv*.5;
    vec3 sum=vec3(0.0);
    vec2 uv=vec2(v_coords.x,(v_coords.y*(1./step_uv.y-1.)+.5)*step_uv.y);
    sum += texture2D(tex,clamp(uv+vec2(0.0,-3.768941421)*step_uv,edge,1.-edge)).rgb*0.0596966924;
    sum += texture2D(tex,clamp(uv+vec2(0.0,-1.877540669)*step_uv,edge,1.-edge)).rgb*0.2447144233;
    sum += texture2D(tex,clamp(uv+vec2(0.0,0.0)*step_uv,edge,1.-edge)).rgb*0.3911777686;
    sum += texture2D(tex,clamp(uv+vec2(0.0,1.877540669)*step_uv,edge,1.-edge)).rgb*0.2447144233;
    sum += texture2D(tex,clamp(uv+vec2(0.0,3.768941421)*step_uv,edge,1.-edge)).rgb*0.0596966924;
#ifdef DEBUG_FLAGS
    sum = mix(sum, vec3(0.0,0.2,0.0), tint * 0.2);
#endif
    gl_FragColor = vec4(sum,1.0) * alpha;
}
