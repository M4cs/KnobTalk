#version 330
in vec2 uv;
out vec4 color;
uniform sampler2D flow;
uniform float clock, energy, reveal;
uniform vec3 voice;
uniform vec4 turn; // morph, clockwise travel, signed confirmation, steps

const vec4 zeros=vec4(14.134725,21.022040,25.010858,30.424876);
float arc(float x,float w){return w*w/(x*x+w*w);}
float gaussian(float x){return exp(-x*x);}
float lineSdf(vec2 p, vec2 a, vec2 b){
    vec2 v=b-a;
    return length(p-a-v*clamp(dot(p-a,v)/dot(v,v),0.,1.));
}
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
    float m=smoothstep(0.,1.,turn.x);
    float travel=turn.y, done=abs(turn.z);
    radial=mix(radial,.288+.012*travel+.006*undulation+.021*sin(done*3.14159),m);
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
    rgb=min(rgb,vec3(a))*mask;
    a*=mask;
    if(m>.0001){
        // DIB rows run top to bottom. Sweep clockwise from twelve o'clock.
        const float tau=6.2831853;
        float angle=fract(theta/tau+.25);
        float sweep=1.-smoothstep(travel-.004,travel+.004,angle);
        if(travel>=.999)sweep=1.;
        vec2 head=vec2(sin(tau*travel),-cos(tau*travel))*radial;
        float spot=length(p-head);
        vec3 mint=vec3(.12,1.,.78);
        vec3 verdict=turn.z>=0.?mint:vec3(1.,.64,.23);
        vec3 tint=mix(mix(vec3(.55,.37,1.),vec3(.08,.94,1.),angle),verdict,done);
        float face=1.-smoothstep(-.004,.023,d);
        float track=gaussian(d/.027);
        float core=1.-smoothstep(.011,.019,abs(d));
        float bloom=gaussian(d/.058);
        float tip=(1.-done)*(1.-smoothstep(.91,1.,travel));
        float flare=gaussian(spot/.053)*tip;
        vec3 dial=vec3(.025,.036,.082)*face;
        dial+=tint*face*(.035+.09*f.z+.13*done)*smoothstep(.04,.31,r);
        dial+=rgb*(.20+.54*sweep)+tint*(.13*track+sweep*(.58*core+.25*bloom)+.42*flare);
        dial+=vec3(.84,1.,1.)*(1.-smoothstep(.019,.034,spot))*tip;
        // Inset index marks light up behind the sweep and melt into the check.
        if(turn.w>=2. && turn.w<=16.){
            float notch=(floor(angle*turn.w)+.5)/turn.w;
            float side=(angle-notch)*tau*.23;
            float lit=smoothstep(notch-.018,notch+.018,travel);
            float mark=length(vec2(side,max(0.,abs(d+.067)-.009)));
            float strength=(1.-smoothstep(.005,.017,mark))*(1.-done);
            dial+=mix(vec3(.20,.24,.32),mix(tint,vec3(1.),.37),lit)*strength;
        }
        float cover=max(face*.91,max(a*(.63+.37*sweep),track*.93));
        // Three strokes of the send arrow resolve into one check or a pause dash.
        vec2 tipA=vec2(0.,-.104);
        float arrow=min(lineSdf(p,vec2(0.,.105),tipA),
                        lineSdf(vec2(abs(p.x),p.y),vec2(.088,-.015),tipA));
        vec2 joint=vec2(-.032,.079);
        float check=min(lineSdf(p,vec2(-.109,.005),joint),
                        lineSdf(p,joint,vec2(.119,-.078)));
        float bar=lineSdf(p,vec2(-.09,0.),vec2(.09,0.));
        float signDist=turn.z>=0.?check:bar;
        float glyph=mix(1.-smoothstep(.011,.022,arrow),1.-smoothstep(.014,.025,signDist),done);
        dial=mix(dial,mix(vec3(.91,.97,1.),verdict,done),glyph);
        cover=max(cover,max(dial.r,max(dial.g,dial.b)));
        a=mix(a,min(1.,cover),m);
        rgb=mix(rgb,min(dial,vec3(1.)),m);
    }
    color=vec4(rgb.bgr,a)*reveal;
}
