#version 330
in vec2 uv;
out vec4 color;
uniform sampler2D flow;
uniform float clock, energy, reveal;
uniform vec3 voice;

const vec4 zeros=vec4(14.134725,21.022040,25.010858,30.424876);
float arc(float x,float w){return w*w/(x*x+w*w);}
float gaussian(float x){return exp(-x*x);}
vec3 palette(float t){
    vec3 cyan=vec3(.02,.9,1.);
    vec3 blue=vec3(.18,.37,1.);
    vec3 lilac=vec3(.76,.38,1.);
    return mix(mix(cyan,blue,.5+.5*cos(t)),lilac,.5+.5*sin(t+1.));
}
void main(){
    vec2 p=(uv-.5)/(.78+.22*reveal);
    float theta=atan(p.y,p.x);
    float t=clock;
    float e=energy;
    float r=length(p);
    vec4 f=texture(flow,vec2(.5)+p*vec2(.34,1.));
    float dist=.005+.038*e;
    float undulation=.48*sin(3.*theta+2.1*t)+.29*cos(2.*theta-t*1.8)
        +.21*sin(5.*theta-t*2.4+f.x*2.)+.19*f.y;
    float radial=.178+.097*e+.020*voice.x+.004*sin(t*2.2)+dist*undulation;
    float d=r-radial;
    vec3 hue=palette(theta-t*.77);
    // A narrow, rotating fold of illuminated fluid around an open centre.
    float envelope=gaussian(d/.075);
    float shadow=gaussian(d/.058);
    vec3 rgb=hue*(.18*envelope+.46*arc(d,.022));
    rgb+=vec3(.07,.49,.75)*f.z*envelope*.52+vec3(.65,.1,.89)*f.w*envelope*.38;
    float alpha=.83*shadow+.24*envelope;
    float phase=theta+log(max(.001,r)/radial)*3.4+t*.96;
    float spiral=pow(.5+.5*cos(3.*phase),7.);
    rgb+=hue*spiral*gaussian((d+.01)/.045)*.69;
    for(int j=0;j<5;j++){
        float i=float(j);
        float z=zeros[j%4];
        float angle=theta+t*.064*z+i*1.257;
        float s=sin(2.*angle+.57*t);
        float off=(.012+.018*e)*s
                 +(.004+voice.y*.011)*sin(3.*theta-t*1.7+i*1.6)
                 +(.002+voice.z*.008)*cos(6.*theta+.29*z*t+i+f.y*2.);
        float power=.28+.64*pow(.5+.5*sin(angle+theta),2.);
        float strand=arc(d-off,.0045+.002*e);
        vec3 tint=mix(hue,palette(theta+i*.53-t),.53);
        rgb+=power*(tint*1.42+vec3(.29,.42,.51))*strand;
        alpha+=power*strand;
    }
    float lip=arc(d+.012*sin(theta*2.-t),.0044);
    rgb+=vec3(.68,.85,1.)*lip*(.9+.34*voice.x);
    rgb+=hue*.068*gaussian((d-.024)/.095);
    rgb=1.-exp(-1.36*rgb);
    float mask=smoothstep(.20,.57,r/radial)*(1.-smoothstep(.38,.49,r));
    float a=max(clamp(alpha,0.,.975),max(rgb.r,max(rgb.g,rgb.b)));
    color=vec4(min(rgb,vec3(a)).bgr,a)*(mask*reveal);
}
