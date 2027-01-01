#version 330
in vec2 uv;
out vec4 color;
uniform sampler2D flow;
uniform float clock, energy, reveal;
uniform vec3 voice;
// Imaginary parts of the first few nontrivial zeta zeros, used as phase ratios.
const vec4 zeros=vec4(14.134725,21.022040,25.010858,30.424876);
const vec3 ice=vec3(.035,.81,1.0), violet=vec3(.49,.19,1.0);
mat2 rotate(float a){return mat2(cos(a),-sin(a),sin(a),cos(a));}
float gauss(float x){return exp(-x*x);}
float arc(float x,float width){return 1./(1.+x*x/(width*width));}
void main(){
    vec2 p=(uv-.5)*vec2(4.,1.);
    float t=clock;
    float e=energy;
    vec3 rgb=vec3(0);
    float alpha=0.;
    float edge=(1.-smoothstep(.34,.498,abs(p.y)))*(1.-smoothstep(1.45,1.99,abs(p.x)));
    p.x/=.74+.21*e+.05*sin(.9*t);
    p.y/=.75+.42*e;
    vec4 f=texture(flow,.5+p/vec2(4.,1.));
    float x=p.x;
    float rim=gauss(x*.94);
    float v=p.y-.055*sin(x*3.6+t*1.7)-.032*sin(x*6.-t*1.85);
    vec3 base=mix(ice,violet,smoothstep(-.85,.72,x));
    vec3 ink=f.z*vec3(.015,.61,.92)+f.w*vec3(.78,.11,.64);
    float radius=.134+.05*e+.028*voice.x;
    float r=length(vec2(x,p.y)*vec2(1.,1.035));
    float phase=atan(p.y,x);
    vec2 q=p;
    q+=f.xy*(.045+.031*e);
    q.y+=.055*(f.z-f.w);
    // Fold grazing rays around the central whirlpool.
    q=rotate((1.95+.29*sin(t*1.3)+.55*voice.x)*exp(-dot(q,q)*4.9))*q;
    float halo=gauss((r-radius)*6.);
    rgb+=base*.22*rim*gauss(v*5.)+ink*.60+halo*vec3(.065,.16,.31);
    alpha+=.8*rim*gauss(v*4.8)+.54*halo+.4*(f.z+f.w);
    for(int j=0;j<8;++j){
        float i=float(j);
        float z=zeros[j%4];
        float phase0=t*(.65+z*.018)+i*.72;
        float w=q.x;
        float y=q.y-.11*sin(w*3.2+phase0)*gauss(w*.75)
           -.047*sin(w*(4.4+z*.09)-t*1.67+i*.58)
           -.016*cos(w*z*.74+phase0+.1*f.z*12.)
           -.06*sin(phase0*.86+w*4.3)*voice.y;
        float gain=(.15+.74*pow(.5+.5*cos(w*4.+phase0),2.))*gauss(w*(.89+.04*sin(phase0)));
        vec3 tint=mix(vec3(.015,.93,.92),vec3(.45,.20,1.),smoothstep(-.72,.54,w+.24*sin(i+t)));
        tint=mix(tint,vec3(1.,.24,.56),smoothstep(.21,1.38,w+.29*sin(i-t)));
        float fiber=arc(y,.004+.0016*voice.z);
        float haze=arc(y,.031);
        rgb+=gain*(tint*(fiber*.99+haze*.20)+vec3(.78,.87,1.)*fiber*fiber*.28);
        alpha+=gain*(fiber+arc(y,.027)*.58);
    }
    // Luminous logarithmic arms orbit a dark aperture.
    float turn=phase+log(max(.012,r))*3.55+t*1.67;
    float spiral=pow(.5+.5*cos(turn*3.),8.)+.36*pow(.5+.5*cos(turn*7.+.7*t),9.);
    float band=gauss((r-radius)*12.);
    vec3 hot=mix(vec3(.06,.88,1.),vec3(.96,.45,.9),.5+.5*sin(phase+t));
    rgb+=hot*band*(spiral*.81+.22);
    float lip=arc(r-radius-.009*sin(phase*3.+t*2.),.008);
    rgb+=lip*(hot*1.35+vec3(.66,.78,1.));
    rgb*=.07+.93*smoothstep(radius*.35,radius*.98,r);
    alpha+=.95*(1.-smoothstep(radius,radius+.1,r));
    // Small glints around the visible filaments.
    vec2 g=p*vec2(48.,52.);
    vec2 id=floor(g);
    float h=fract(sin(dot(id,vec2(31.61,17.53)))*4359.48);
    float glint=smoothstep(.946,.999,h)*gauss(length(fract(g)-.5)*6.4)*gauss(v*4.4)*rim;
    rgb+=vec3(.7,.95,1.)*glint*(.5+1.9*voice.z)*(.5+.5*cos(t*4.+h*1000.));
    rgb=1.-exp(-rgb*(1.22+.42*e));
    alpha=max(clamp(alpha,0.,.94),max(rgb.r,max(rgb.g,rgb.b)));
    float fade=edge*reveal;
    color=vec4(min(rgb,vec3(alpha)).bgr*fade,alpha*fade);
}
