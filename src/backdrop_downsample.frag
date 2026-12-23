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
uniform vec2 sample_dx;
uniform vec2 sample_dy;
uniform vec2 sample_min;
uniform vec2 sample_max;
uniform int sample_taps;
varying vec2 v_coords;
#ifdef DEBUG_FLAGS
uniform float tint;
#endif

// The exact transformed texture footprint and crop bounds are provided by
// the renderer for this draw. Every tap is spatial within this destination
// pixel, and clamped to texel centers inside the original source crop.
vec4 sample_offset(vec2 offset) {
    return texture2D(tex, clamp(v_coords + sample_dx*offset.x + sample_dy*offset.y,
                               sample_min,sample_max));
}
vec4 sample_texel(vec2 point,vec2 phase) {
    return sample_offset(fract(point+phase)-.5);
}
void main() {
    vec4 color;
    if (sample_taps == 1) {
        color=sample_offset(vec2(0.));
    } else if (sample_taps == 4) {
        // A true 4:1 box if aligned: four bilinear pairs cover 4x4 texels.
        color=(sample_offset(vec2(-.25,-.25))+sample_offset(vec2(.25,-.25))+
               sample_offset(vec2(-.25,.25))+sample_offset(vec2(.25,.25)))*.25;
    } else {
        // R2 low-discrepancy points, statically shifted over the destination
        // pixel lattice. Unlike a regular grid, the sampling error does not
        // coherently follow repeating glyph/grid periods. No frame counter,
        // time, previous frame, motion vector or temporal accumulation.
        vec2 pixel=floor(gl_FragCoord.xy);
        vec2 phase=fract(vec2(dot(pixel,vec2(.754877666,.569840296)),
                              dot(pixel,vec2(.438579,.321979))));
        vec4 sum=vec4(0.);
        sum += sample_texel(vec2(0.754877666,0.569840296),phase);
        sum += sample_texel(vec2(0.509755332,0.139680592),phase);
        sum += sample_texel(vec2(0.264632998,0.709520888),phase);
        sum += sample_texel(vec2(0.019510664,0.279361184),phase);
        sum += sample_texel(vec2(0.774388330,0.849201480),phase);
        sum += sample_texel(vec2(0.529265996,0.419041776),phase);
        sum += sample_texel(vec2(0.284143662,0.988882072),phase);
        sum += sample_texel(vec2(0.039021328,0.558722368),phase);
        sum += sample_texel(vec2(0.793898994,0.128562664),phase);
        sum += sample_texel(vec2(0.548776660,0.698402960),phase);
        sum += sample_texel(vec2(0.303654326,0.268243256),phase);
        sum += sample_texel(vec2(0.058531992,0.838083552),phase);
        sum += sample_texel(vec2(0.813409658,0.407923848),phase);
        sum += sample_texel(vec2(0.568287324,0.977764144),phase);
        sum += sample_texel(vec2(0.323164990,0.547604440),phase);
        sum += sample_texel(vec2(0.078042656,0.117444736),phase);
        color=sum*.0625;
    }
    // The default Smithay texture shader's premultiplied alpha and opacity
    // semantics are unchanged, including external texture variants.
#ifdef NO_ALPHA
    color=vec4(color.rgb,1.)*alpha;
#else
    color*=alpha;
#endif
#ifdef DEBUG_FLAGS
    if(tint==1.)color=vec4(0.,.2,0.,.2)+color*.8;
#endif
    gl_FragColor=color;
}
