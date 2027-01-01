#version 330
// Two-dimensional semi-Lagrangian flow. Velocity, cool dye, warm dye.
in vec2 uv;
out vec4 result;
uniform sampler2D flow;
uniform sampler2D auxiliary;
uniform int pass;
uniform float dt, clock;
uniform vec3 voice;
uniform float energy;
const float aspect=4.0;
vec2 perp(vec2 v){return vec2(-v.y,v.x);}
float curl(vec2 p){return exp(-4.0*dot(p,p));}
vec2 vortex(vec2 d, float core) {
    float r2=dot(d,d);
    return perp(d)*(1.-exp(-r2/core))/(r2+.001);
}
void main(){
    vec2 px=1./vec2(textureSize(flow,0));
    vec2 p=(uv-.5)*vec2(aspect,1.);
    vec2 dx=vec2(px.x,0),dy=vec2(0,px.y);
    vec4 v=texture(flow,uv);
    if(pass==0) {
        vec2 old=uv-dt*v.xy/vec2(aspect,1.);
        vec4 adv=texture(flow,old);
        float a=clock;
        float amp=.55+.70*energy;
        vec2 drive=vec2(0.);
        // Counter-rotating jets and two slowly precessing vortex cores.
        for(int n=0;n<2;n++){
            float side=n==0?-1.:1.;
            vec2 c=vec2(side*(.36+.11*sin(a*.79+side)),.07*sin(a*1.23+side*2.));
            drive+=vortex(p-c,.019)*side*.135;
            c=vec2(side*(.9+.19*cos(a*.83+side)),.08*cos(a*1.45+side));
            drive-=vortex(p-c,.011)*side*(.072+.06*voice.z);
        }
        drive+=vortex(p,.018+.01*voice.x)*(.16+.16*voice.x);
        drive*=exp(-p.y*p.y*12.-p.x*p.x*.5)*amp;
        vec2 vel=mix(adv.xy,drive,1.-exp(-dt*6.0));
        vel+=perp(p)*dt*exp(-dot(p,p)*15.)*energy*14.;
        float line=p.y-.055*sin(4.2*p.x+a*1.8)-.06*cos(p.x*6.-a*1.4);
        vec2 dye=adv.zw*exp(-dt*1.75);
        float source=exp(-line*line*1600.-p.x*p.x*1.9);
        dye+=source*vec2(.54-.45*tanh(p.x*4.),.54+.45*tanh(p.x*4.))*dt*(5.+energy*13.);
        float boundary=smoothstep(.0,.09,min(uv.y,1.-uv.y))*smoothstep(.0,.1,min(uv.x,1.-uv.x));
        result=vec4(vel,min(dye,vec2(1.4)))*boundary;
    } else if(pass==1) {
        float divergence=.5*(texture(flow,uv+dx).x-texture(flow,uv-dx).x
                            +texture(flow,uv+dy).y-texture(flow,uv-dy).y);
        result=vec4(0,divergence,0,1);
    } else if(pass==2) {
        float p0=.25*(texture(flow,uv+dx).x+texture(flow,uv-dx).x+
                      texture(flow,uv+dy).x+texture(flow,uv-dy).x-v.y);
        result=vec4(p0,v.y,0,1);
    } else {
        vec2 grad=.5*vec2(texture(auxiliary,uv+dx).x-texture(auxiliary,uv-dx).x,
                         texture(auxiliary,uv+dy).x-texture(auxiliary,uv-dy).x);
        result=vec4(v.xy-grad,v.zw);
    }
}
