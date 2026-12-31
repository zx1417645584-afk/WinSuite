import numpy as np, sys, json,base64,struct


from pathlib import Path
# Usage: python fitted.py <output folder> <folder with cut_*.png and base_*.png>
from PIL import Image
# NumPy and SciPy are build dependencies only.
from scipy.interpolate import CubicSpline, PchipInterpolator
from numpy import pi,cos,sin,exp,sqrt
out=Path(sys.argv[1])
out.mkdir(exist_ok=True,parents=True)
names='shinkai hitagi deepseek gemini'.split()
# Landmarks in the reference camera, x right, y down, depth toward camera
data=[
[165,300,590, [344,230,384,266], [235,332,138,391,260,362,307,385,405,335], [368,352,428,438,531,365,544,316], [275,860,277,1120,316,1105],],
[58,343,569,[345,142,401,186],[251,279,182,405,311,395,366,411,442,254],[398,295,479,405,562,322,565,255],[353,843,388,1120,284,1092],],
[171,375,619,[381,245,425,285],[280,369,225,484,346,484,397,501,473,347],[425,389,494,485,563,414,575,349],[374,877,393,1134,325,1103],],
[117,355,598,[357,197,412,246],[257,340,209,452,335,453,389,472,449,312],[418,354,482,455,564,382,578,317],[362,870,371,1137,302,1100],]]
def clip(a):return np.clip(a,0,1)
def build(i):
 name=names[i]
 top,c,hip,(hx,hy,nx,ny),(sx,sy,ex,ey,wx,wy,gx,gy,bx,by),(lx,ly,ax,ay,ux,uy,fx,fy),(kx,ky,rx,ry,tx,ty)=data[i]
 scale=1.66/(1247-top)
 def point(x,y,z):return np.array([x-c,1247-y,z])*scale
 bones={};nodes=[];pos=[]
 def bone(n,parent,x,y,z):
  p=point(x,y,z);j=len(nodes);bones[n]=j
  if parent:
   k=bones[parent];nodes[k].setdefault('children',[]).append(j);v=p-pos[k]
  else:v=p
  nodes.append(dict(name=n,translation=v.tolist()));pos.append(p)
 bone('hips',None,c,hip,0)
 bone('spine','hips',c,hip-69,0)
 bone('chest','spine',c,sy+110,0)
 bone('upperChest','chest',c,sy+38,0)
 bone('neck','upperChest',hx-22,hy+68,0)
 bone('head','neck',hx,hy,20)
 bone('locks','head',hx-30,hy+55,-45)
 bone('train','hips',c,hip+125,-60)
 for side,(X,Y) in zip(['left','right'],[[(347,1215),(278,1246)],[(322,1194),(428,1246)],[(360,1199),(433,1246)],[(337,1193),(419,1246)]][i]):
  bone(side+'Sole','hips',X,Y,0)
 bone('instrument','upperChest',bx,by,91)
 bone('contact','instrument',bx,[312,235,329,289][i],119)
 bone('grip','upperChest',gx,gy,176)
 fingers=['Index','Middle','Ring','Little','Thumb']
 digits={}
 for side,X,Y,E,F,W,H,Z,U,V in [('right',sx,sy,ex,ey,wx,wy,47,112,178),('left',lx,ly,ax,ay,ux,uy,-15,22,100)]:
  bone(side+'Shoulder','upperChest',(X+c)/2,Y+4,0)
  bone(side+'UpperArm',side+'Shoulder',X,Y,Z)
  bone(side+'LowerArm',side+'UpperArm',E,F,U)
  bone(side+'Hand',side+'LowerArm',W,H,V)
  for f,t in enumerate(fingers):
   parent=side+'Hand'
   if side=='right':
    # Knuckles follow the tilted stick, fingertips curl around its near edge
    # Fan the four rays over the frog; the short fourth finger rests on the stick.
    path=np.array([
      [[8,-23,8],[20,-17,14],[25,-8,12],[23,-2,5]],
      [[1,-22,9],[10,-12,16],[11,-1,15],[7,7,7]],
      [[-7,-20,9],[0,-9,15],[1,1,13],[-3,9,5]],
      [[-15,-19,7],[-12,-11,11],[-12,-3,9],[-14,2,4]],
      [[wx-gx+6,wy-gy+4,-6],[-24,-1,-11],[-16,4,-12],[-8,2,-7]]
    ])[f]+[gx,gy,176]
    if f<4:
     path[1:,1]+=np.array([1,4,7])
     path[1:,0]-=np.array([0,2,3])
   else:
    q=fx+5+9.65*f
    high=[0,5,7,5][i]
    path=[[q+3,fy+26,116],[q+5,fy+11-high+.7*f,129],[q,fy+1-high+1.65*f,126],[q-4,fy+2-high+1.65*f,118]]
    if f==4:path=[[ux+3,uy-5,96],[fx-4,fy+32,89],[fx,fy+20,87],[fx+3,fy+12,94]]
   path=np.asarray(path,float).tolist()
   digits[side+t]=path
   for j,part in enumerate(['Proximal','Intermediate','Distal']):
    bone(side+t+part,parent,*path[j]);parent=side+t+part
  X,Y=(rx,ry) if side=='right' else (tx,ty)
  bone(side+'UpperLeg','hips',c+(-32 if side=='right' else 32),hip,0)
  bone(side+'LowerLeg',side+'UpperLeg',kx if side=='right' else tx+14,ky,34 if side=='right' else -34)
  bone(side+'Foot',side+'LowerLeg',X,Y,32 if side=='right' else -32)
 nb=len(nodes)
 doc=dict(asset=dict(version='2.0',generator='DeskPilot | Concert atelier'),scene=0,scenes=[dict(nodes=[0],extras=dict(concert=name))],nodes=nodes,meshes=[],materials=[],accessors=[],bufferViews=[])
 buf=bytearray()
 def view(b):
  while len(buf)%4:buf.append(0)
  doc['bufferViews'].append(dict(buffer=0,byteOffset=len(buf),byteLength=len(b)));buf.extend(b);return len(doc['bufferViews'])-1
 def acc(v,typ='f',limit=False):
  v=np.asarray(v,dtype=typ)
  a=dict(bufferView=view(v.tobytes()),componentType={'f':5126,'I':5125,'B':5121}[typ],count=len(v),type={1:'SCALAR',2:'VEC2',3:'VEC3',4:'VEC4',16:'MAT4'}[v.shape[1]])
  if v.shape[1]!=16:doc['bufferViews'][a['bufferView']]['target']=34963 if typ=='I' else 34962
  if limit:a.update(min=v.min(0).tolist(),max=v.max(0).tolist())
  doc['accessors'].append(a);return len(doc['accessors'])-1
 ib=np.tile(np.eye(4),(nb,1,1));ib[:,3,:3]=-np.array(pos)
 doc['skins']=[dict(joints=list(range(nb)),skeleton=0,inverseBindMatrices=acc(ib.reshape(nb,16)))]
 # All cross sections are authored in the reference camera's pixel units.
 def rgb(h):return (np.array(list(bytes.fromhex(h)))/255.)**2.2
 def unit(v):return v/np.maximum(np.linalg.norm(v,axis=-1,keepdims=True),1.e-9)
 skin=['ffdbc1','ffe5d4','e7cdd0','ffe4d3'][i]
 hair=['232435','543553','214783','cec8e1'][i]
 gloss=['39394b','784765','3665a5','eee2f2'][i]
 dress=['181925','39243e','182956','282950'][i]
 edge=['a98761','a44b69','67b9d1','edcd95'][i]
 gold='ecbb72';ink='281c30';ivory='fff4e1'
 # Sample local dye, crease highlights and decoration into vertex colours.
 # Only matching material areas are used. No projected image, alpha card or camera-dependent UVs.
 refs=Path(sys.argv[2])
 source=np.array(Image.open(refs/('cut_'+name+'.png')).convert('RGBA'))/255.
 plate=np.array(Image.open(refs/('base_'+name+'.png')).convert('RGBA'))/255.
 group=[]
 def flush(title):
  if not group:return
  coords,cols,joints,weights,faces=zip(*group)
  v=np.vstack(coords);T=np.vstack([q+o for q,o in zip(faces,np.cumsum([0]+[len(q) for q in coords]))])
  rgb0=np.vstack(cols)
  xx,yy,zz=v.T
  y0=np.clip(np.rint(yy).astype(int),0,1279);x0=np.clip(np.rint(xx).astype(int),0,719)
  sRGB=(source if 'arm' in title else plate)[y0,x0]
  r,g,b,alpha=sRGB.T
  shade=sRGB[:,:3]**2.2
  mask=alpha>.7
  power=np.zeros(len(v))
  if title.startswith(('Bodice','Slit')):
   dyed=(rgb0[:,0]<.12)&(rgb0[:,2]<.40)
   cloth=[(r<.29)&(b<.35),(b>g*1.10)&(b>r*.73)&(r<.52),(b>r*1.26)&(b>g*1.05),(b>r*1.08)&(b>g*1.07)][i]
   power=clip((zz-8)/45)*dyed*cloth*clip((yy-sy-29)/32)*.92
  if title.startswith('Stockings'):
   power=(r>.32)*(r>b*.7)*(r<.97)*.48*(yy>hip+74)*(yy<1106)
  if title.startswith('Combed'):
   hairMask=[(r<.39)&(b<.45),(r>g*1.24)&(b>g*1.25),(b>r*1.39)&(b>g*1.23),(b>r*.97)&(b>g*1.01)&(r>.38)][i]
   power=hairMask*clip((zz+35)/57)*.57*(yy<hy+55)
   power+=hairMask*.51*(yy>=hy+55)
  if title.startswith('Violin'):
   woodArea=[(r<.52)&(b<.64),(r>g*1.2)&(g<.58),(b>r*1.2),(r>b*.97)&(g>.55)][i]
   power=woodArea*clip((zz-96)/23)*.44*(xx<bx+95)*(rgb0[:,0]<.8)
  if 'arm' in title:
   nearSkin=(r>.63)&(r>=g*.98)&(b<=r*1.14)
   power=nearSkin*.33*(rgb0[:,0]>.46)
  strength=(mask*power)[:,None]
  rgb0=(1-strength)*rgb0+strength*shade
  v=(v-[c,1247,0])*[scale,-scale,scale]
  normal=np.zeros_like(v)
  f=np.cross(v[T[:,1]]-v[T[:,0]],v[T[:,2]]-v[T[:,0]])
  for j in range(3):np.add.at(normal,T[:,j],f)
  normal[np.linalg.norm(normal,axis=1)<1e-14]=[0,0,1]
  mat=len(doc['materials'])
  doc['materials'].append(dict(name=title,doubleSided=True,pbrMetallicRoughness=dict(metallicFactor=.03,roughnessFactor=.63)))
  attrs=dict(POSITION=acc(v,limit=True),NORMAL=acc(unit(normal)),COLOR_0=acc(clip(rgb0)),JOINTS_0=acc(np.vstack(joints),'B'),WEIGHTS_0=acc(np.vstack(weights)))
  doc['meshes'].append(dict(name=title,primitives=[dict(attributes=attrs,indices=acc(T.reshape(-1,1),'I'),material=mat)]))
  doc['scenes'][0]['nodes'].append(len(nodes));nodes.append(dict(name=title,mesh=mat,skin=0));group.clear()
 def surface(p,col,joint,wrap=True,flip=False):
  m,n,_=p.shape
  V=p.reshape(-1,3)
  C=np.broadcast_to(rgb(col) if isinstance(col,str) else col,p.shape).reshape(-1,3)
  J=np.zeros((m*n,4),int);W=np.zeros_like(J,float);W[:,0]=1
  if isinstance(joint,str):J[:,0]=bones[joint]
  else:
   labels,amount=joint
   t=np.broadcast_to( np.clip(amount,0,len(labels)-1),(m,n)).flatten()
   k=np.minimum(t.astype(int),len(labels)-2)
   ids=np.array([bones[x] for x in labels]);J[:,0]=ids[k];J[:,1]=ids[k+1]
   W[:,1]=t-k;W[:,0]=1-W[:,1];J[W<=1.e-8]=0
  l=np.arange(m*n).reshape(m,n)[:-1];r=np.roll(l,-1,axis=1)
  if not wrap:l=l[:,:-1];r=r[:,:-1]
  l=l.ravel();r=r.ravel();tri=np.vstack([np.c_[l,l+n,r],np.c_[r,l+n,r+n]])
  group.append((V,C,J,W,tri[:,::-1] if flip else tri))
 def ring(n):return np.arange(n)[None,:]*2*pi/n
 def pack(*a):return np.stack(np.broadcast_arrays(*a),-1)
 def tube(points,width,col,bone,depth=None,hint=(0,0,1),steps=18,sides=10,twist=0):
  p=np.array(points,float);t=np.linspace(0,1,steps);u=np.linspace(0,1,len(p))
  line=CubicSpline(u,p,bc_type='natural');mid=line(t);T=unit(line(t,1))
  A=unit(np.cross(T,hint))
  # Parallel transport prevents twists at inflections.
  if np.linalg.norm(A[0])<.1:A[0]=unit(np.cross(T[0],[0,1,0]))
  for k in range(1,len(t)):A[k]=unit(A[k-1]-T[k]*np.dot(A[k-1],T[k]))
  B=unit(np.cross(A,T))
  def profile(v):
   return np.full((len(t),1),v) if np.isscalar(v) else PchipInterpolator(np.linspace(0,1,len(v)),v)(t)[:,None]
  r=profile(width);d=r if depth is None else profile(depth)
  a=ring(sides)+twist*t[:,None]
  xyz=mid[:,None,:]+A[:,None,:]*(r*sin(a))[...,None]+B[:,None,:]*(d*cos(a))[...,None]
  if callable(bone):bone=bone(t[:,None])
  if callable(col):col=col(t[:,None],a)
  surface(xyz,col,bone)
 def loft(rows,col,joint,steps=42,sides=52,modify=None):
  # y, center x, center depth, horizontal radius, sagittal radius
  R=np.array(rows,float);y=np.linspace(R[0,0],R[-1,0],steps)[:,None]
  x,z,w,d=np.moveaxis(PchipInterpolator(R[:,0],R[:,1:])(y),-1,0)
  a=ring(sides);P=pack(x+w*sin(a),y,z+d*cos(a))
  if modify:P=modify(P,y,a)
  surface(P,col(y,a) if callable(col) else col,joint(y) if callable(joint) else joint)
 def bead(o,r,col,joint,rot=None,n=18):
  a=ring(n);v=np.linspace(-pi/2+.001,pi/2-.001,n//2+2)[:,None]
  p=pack(cos(v)*sin(a),sin(v),cos(v)*cos(a))*r
  surface(o+(p if rot is None else p@rot.T),col,joint)
 # Local head axes. The face is turned and bowed as a unit.
 size=[.97,1.15,1.09,1.12][i]
 # Fit the near ear, lash, nose, mouth and chin to the reference camera.
 from scipy.spatial.transform import Rotation
 px,py,turn,nod,roll,Xs,Ys,Zs=[[347.88365, 230.68114, 59.88429, -6.16453, 27.3265, 0.88149, 0.96212, 0.85431], [348.10309, 144.41778, 46.53076, 2.18915, 6.99462, 1.1875, 1.21135, 1.17317], [380.05487, 248.12007, 42.20212, 3.2107, 6.60841, 1.08127, 1.08461, 1.0834], [359.16153, 200.04984, 48.83358, 9.39232, 2.86591, 1.20361, 1.15683, 1.23683]][i]
 R=Rotation.from_euler('xyz',[-nod,turn,roll],degrees=True).as_matrix()
 origin=np.array([px,py,22])
 def head(p):return origin+(np.asarray(p)*[Xs,Ys,Zs])@R.T
 def line(pts,w,col,dep=None,n=20,k=10):
  tube(head(pts),np.array(w)*size,col,'head',dep,R[:,2],n,k)
 def jewel(o,r,col):bead(head(o),np.array(r)*size,col,'head',R)
 # Continuous cheek, chin, orbit, nose bridge, nostril and two lips.
 profile=np.array([[-63,.5,1,0],[-59,23,25,-2],[-46,44,47,-2],[-26,53,56,-1],[-5,54,57,0],[12,52,55,1],[24,48,49,5],[37,41,40,11],[47,32,31,17],[56,20,20,23],[61,12,12,29],[64,.45,.6,36]])
 cr=PchipInterpolator(profile[:,0],profile[:,1:])
 def features(x,y):
  def g(X,Y,w,h):return exp(-((x-X)/w)**2-((y-Y)/h)**2)
  f=9*g(0,24,5.9,5)+5*g(0,16,5.5,13)+1.9*g(0,29,9,3)
  f+=2.4*g(0,38,13,3.8)+2.2*g(0,43,9,2.4)-1.4*g(0,40,10,1.2)+2*g(0,53,12,6)
  for sign in [-1,1]:
   f+=2.7*g(25*sign,22,14,10)-3.4*g(21*sign,6,14,8)+1.7*g(21*sign,-5,13,5)
  return f
 def face(x,y,off=0):
  w,d,z=np.moveaxis(cr(y),-1,0)
  return pack(x,y,z+d*sqrt(clip(1-(x/w)**2))+features(x,y)+off)
 y=np.linspace(-63,64,122)[:,None];a=ring(144);w,d,z=np.moveaxis(cr(y),-1,0)
 x=w*sin(a);Z=z+d*cos(a)+features(x,y)*clip(cos(a)*2)
 blush=exp(-((abs(x)-26)/13)**2-((y-21)/8)**2)*clip(cos(a))
 surface(head(pack(x,y,Z)),rgb(skin)*(1-blush[...,None]*[0,.21,.17]),'head')
 for sign in [-1,1]:
  jewel([sign*51,14,-3],[8,14,7],skin)
  jewel([sign*54,14,1],[4.3,9,4.7],'d48e85')
  b=np.linspace(-.65*pi,.83*pi,18)
  line(pack(sign*(53+4*cos(b)),14+10*sin(b),5),[.25,1.6,1.2,.15],skin)
  x=sign*np.linspace(8,38,22);q=(abs(x)-8)/30
  def trace(y,h,col,d=1):line(face(x,y,d),h,col,n=32)
  trace(-7-4*sin(q*pi)-1.8*q,[.35,1.65,1.35,.2],hair)
  closed=i in [0,3]
  upper=8-6*q+(3.5 if closed else -4.25)*sin(q*pi)
  lower=8-5*q+7.1*sin(q*pi)
  if not closed:
   v=np.linspace(.001,.999,15)[:,None]
   xx=x+v*0;yy=upper+v*(lower-upper)
   surface(head(face(xx,yy,1.25+1.6*sin(pi*v)*sin(pi*q))),ivory,'head',False,sign<0)
   for rad,dist,col in [(5.55,3.1,ink),(4.65,3.45,['463251','714c95','2465a2','605596'][i]),(2.6,3.8,ink),(1.1,4.1,'ffffff')]:
    a=ring(32);rr=np.linspace(.01,rad,7)[:,None]
    surface(head(face(sign*21+1+rr*sin(a)-(2 if rad<2 else 0),6.3+rr*cos(a)-(2.4 if rad<2 else 0),dist)),col,'head',True,sign>0)
   trace(lower,[.12,.42,.6,.16],ink,1.7)
  trace(upper-2.2,[.12,.72,.69,.08],'bf807b',.85)
  trace(upper,[.15,1.15,1.65,1.9,.26],ink,2.2)
  for j in range(3):
   u=sign*(32+j*2)
   line(face(np.array([u,u+sign*3,u+sign*(5+j*.7)]),np.array([upper[17+j],upper[17+j]-1,upper[17+j]-3-j]),2.1),[.93,.7,.04],ink,n=10)
  line(face(sign*np.array([2.5,4,6]),np.array([28.1,28,27.7]),.5),[.1,.38,.04],'af7065',n=9)
 x=np.linspace(-11,11,26);line(face(x,40-.7*(x/10)**2,.75),[.08,.72,.6,.08],'964e55')
 line(face(x*.7,42.4-(x/11)**2,.65),[.1,.8,.05],'ed9b95')
 flush('Portrait • eyelids and lips')

 # Scalp arranged in combed meridians. Separate tapered locks frame the face.
 a=ring(144);s=np.linspace(.006,1,44)[:,None]
 terminal=1.85-.56*np.tanh(2.4*(cos(a)-.45))
 polar=s*terminal
 az=a+.22*sin(polar*1.6)+.27*cos(a)*sin(polar*2.5)
 def cap(p,q,offset):
  return pack((60+offset)*sin(p)*sin(q),-4-(67+offset)*cos(p),-2+(65+offset)*sin(p)*cos(q))
 ripple=.38*cos(19*a+.85*sin(31*a))*sin(polar)**2
 surface(head(cap(polar,az,ripple)),rgb(hair)*(.99+.08*cos(a*19))[...,None],'head')
 def lock(P,width,shade=hair,dep=3,steps=28):
  P=np.array(P);line(P,width,shade,[.22,dep,dep*.75,.08],steps,12)
 for j in range(24):
  a0=2*pi*j/24+.046*sin(j*3.1)
  p=np.linspace(.12,1.9-.76*np.tanh(2.7*(cos(a0)-.44)),9)
  q=a0+.22*sin(p*1.6)+.27*cos(a0)*sin(p*2.5)+.035*sin(p*3+j)+(.49*sin(p*1.9+.38) if i==0 else .03)
  strand=cap(p,q,-.67 if i==0 else -.05)
  strand[:,0]+=10*exp(-p*p*3.2)
  strand[:,1]+=1.7*exp(-p*p*3.2)
  lock(strand,[.08,4.2,7+2*sin(j),5,.06],gloss if j%7==1 else hair,1.3+.38*cos(j*2.3),32)
  if j%3==0 and i!=0:line(strand+[.7,0,.4],[.04,.31,.26,.04],gloss,n=27,k=6)
 if i==0:
  for j in range(8):
   o=j*2.3
   lock([[6+o,-52,36],[16+o*.5,-42,54],[-5+o,-22-j*1.25,62-j*.37],[-37+o*.45,-9-j*1.9,52-j*.3],[-54,-1-j*1.7,24],[-58,3+j*1.5,-12],[-40,7+j,-51],[-9,9+j,-68]],[1,6,6.2,4,.3],gloss if j in [1,5] else hair,3.2)
  for j in range(4):
   lock([[19,-44,45],[36,-22,54],[45+j*2,-4,40],[52+j,15+j*6,27-j*3]],[1,7,5,.08],hair,3)
  def atTarget(x,y,z):
   return ((np.array([x,y,z])-origin)@R)/[Xs,Ys,Zs]
  # The swept fringe flows back from the right temple to the jewellery at the nape.
  for j in range(7):
   path=np.array([[397-j*2,194-j*1.6,44],[385-j*2.8,202-j*2,61],[359-j*2,216-j*2.4,81],[326-j,224-j*2.5,83],[304,222-j*2,66],[284,214-j*.5,19]])
   tube(path,[.1,3.3,4.5,3.2,2,.08],['21212d','2b2c37','22212b','282834'][j%4],'head',[.1,1.3,1.9,1.1,.2],steps=35,sides=12)
  bun=atTarget(287,240,-12)
  jewel(bun,[25,24,24],hair)
  for j in range(14):
   u=np.linspace(-1.3,1.5,10);q=j*pi/7+.74*u
   pp=bun+pack(26*cos(u)*sin(q),24*sin(u),24*cos(u)*cos(q))
   lock(pp,[.1,7,8,5,.12],gloss if j%4==0 else hair,4.4)
  jewel(atTarget(281,213,5),[7,7,7],gold);jewel(atTarget(279,212,9),[4.4,4.6,4.4],'9d3636')
  tube([[390,209,59],[374,222,77],[343,231,86],[309,227,75],[281,216,25]],[.06,1.3,1.45,.78,.05],hair,'head',steps=35)
 else:
  for sign in (-1,1):
   for j in range(5):
    u=sign*(6+j*9)
    lock([[8,-57,30],[u*.58+4,-41,50],[u*.82,-24,61-abs(u)*.21],[u,-11+j,62-abs(u)*.29],[u+sign*(3+j),-4+j**2*1.9,60-j*7]],[1,9,7,5,.08],gloss if j==2 else hair,3.5)
   for j in range(3):
    lock([[sign*38,-39,30],[sign*49,-13,36],[sign*(47+3*j),15,32-j*5],[sign*47,36+j*3,29-j*4],[sign*(40+5*j),50+j*8,33-j*6]],[.1,7,6,3,.12],hair,3)
  for j in range(23):
   q=(j-11)/11
   wavy=i==2
   p=np.array([[hx+q*48,hy-19,-7-35*(1-q*q)],[hx-6+q*64,hy+57,-31-49*(1-q*q)],[c-34+q*92,sy-7+q*16,-65-26*(1-q*q)],[c-72+q*123,sy+69,-74+24*q],[c-83+q*164,sy+144+25*sin(j),-77-27*cos(j)],[c-61+q*177,sy+[0,260,184,203][i]+43*sin(j*3.7),-63+39*sin(j)]],float)
   if wavy:
    p[2:,0]-=[30,45+25*cos(j),32,52+25*sin(j)]
    p[3:,1]-=[8,25,39]
   if i==3:p[2:,0]-=[5,23,17,14]
   if i==1 and j in [0,2,4]:p[2:,0]-=[22,58,27,42]
   p[2:,2]+=22*cos(j*2.3)
   p[3:,0]+=np.array([17,35,25])*sin(3.21*j)
   if i==2:p[3:,0]+=np.array([21,-14,45])*cos(j*.84)
   if i==2:
    p[2:,0]-=[25,17,13,16]
    p[3:,0]=np.minimum(p[3:,0],345)
    p[3:,0]=np.maximum(p[3:,0],100+20*sin(j))
   if i==3:p[2:,0]=np.minimum(p[2:,0],362+15*sin(j))
   if i==1 and j>15:p[2:,0]-=13
   tube(p,[3,21,24,17,11,.12],gloss if j%4==0 else hair,lambda t:(['head','locks'],clip((t-.15)*1.6)),[1,10,12,10,6,.06],steps=46,sides=14,twist=.42*sin(j))
   tube(p+[0,0,10],[.12,1.8,2,1.6,.12],gloss,lambda t:(['head','locks'],clip((t-.15)*1.6)),steps=38,sides=6)
  if i==1:
   for j in (0,5):line([[-49,-10+j,36],[-41,-8+j,49],[-34,-6+j,53]],.87,'e2c6ec')
  if i in (1,2,3):
   paths=[None,
    [[[300,130],[233,230],[78,332],[40,383],[46,412]],[[293,142],[231,226],[157,301],[128,364],[138,412]],[[287,157],[237,244],[141,340],[77,440],[67,496]]],
    [[[356,217],[285,269],[182,268],[145,292],[150,344]],[[357,239],[224,314],[128,328],[99,363],[119,384]],[[331,262],[268,323],[155,356],[141,404],[91,413]],[[320,279],[242,345],[165,465],[185,518],[209,543]]],
    [[[303,183],[246,236],[182,221],[152,236],[137,249]],[[305,199],[226,282],[127,317],[115,363],[128,402]],[[303,231],[234,311],[121,350],[76,383],[97,435]],[[288,255],[215,328],[88,401],[73,463],[97,479]]]][i]
   for j,pp in enumerate(paths):
    P=np.c_[pp,np.linspace(-21,-98,5)]
    tube(P,[.25,2,1.6 if i==1 else 4,2,.1],gloss,lambda t:(['head','locks'],t),steps=56,sides=8)
  if i==2:
   lock([[-68,-24,24],[-58,-15,36],[-45,-17,42],[-36,-19,43]],[.08,4,5,.1],'65d8ff',2.8)
   line([[-62,-18,33],[-66,-13,31],[-71,-13,29]],[.9,2,.1],'65d8ff')
  if i==3:
   for j in range(3):
    v=np.linspace(0,1,24);q=v*16+2*pi*j/3
    tube(pack(hx-51+6*sin(q)+11*v,hy+12+(sy-hy)*v,51+6*cos(q)+31*v),[2,5,4,3,.1],gloss if j==0 else hair,'head',steps=62)
   for j in range(8):
    a=j*pi/4;r=17 if j%2==0 else 10
    line([[-47,-21,39],[-47+r*.4*cos(a),-21+r*.4*sin(a),42],[-47+r*cos(a),-21+r*sin(a),39]],[1.6,2.2,.09],gold,n=8)
 for sign in [-1,1]:
  o=head([sign*55,24,2]);bead(o,[2.8]*3,gold,'head')
  if i==0 and sign<0:o=np.array([323,246,82])
  if i!=1:
   tube([o,o+[0,8,0],o+[0,13,1]],.67,gold,'head',steps=8)
   loft([[o[1]+11,o[0],o[2],.2,.2],[o[1]+18,o[0],o[2],3.1,3.1],[o[1]+21,o[0],o[2],.15,.15]],ivory,'head',10,12)
 if i==3:
  # Loose shoulder streamers; individual front and back folds.
  for j,path in enumerate([[[278,349,-50],[244,519,-93],[184,614,-85],[63,713,-57],[83,758,-51],[68,806,-53],[97,859,-38]],[[417,380,-42],[450,482,-52],[493,569,-56],[475,641,-56],[411,705,-64],[220,722,-86],[148,797,-54]]]):
   tube(path,[6,13,19,23,15,10,.12],'a5bdc9',lambda t:(['upperChest','locks'],t),[2,4,5,4,3,.2],steps=68,twist=2.2)
   tube(np.array(path)+[0,0,4],[.2,1.3,1,.2],gold,lambda t:(['upperChest','locks'],t),steps=68)
 flush('Combed locks and jewellery')

 # Neck, clavicles, rib cage and waist share horizontal section loops.
 mid=(sx+lx)/2
 def bodyWeight(y):return (['upperChest','chest','spine','hips'],np.interp(y,[sy+28,sy+96,hip-69,hip],range(4)))
 rows=[[hy+12,hx-13,6,18,21],[hy+44,hx-22,5,24,24],[sy-33,mid+4,3,26,26],[sy-17,mid,4,65,35],[sy,mid,5,(lx-sx)/2+7,41],[sy+34,mid+3,4,74,54],[sy+68,mid+8,6,73,62],[sy+113,mid+8,4,62,48],[hip-90,c+3,2,54,46],[hip-52,c,0,66,54],[hip,c,0,84,66],[hip+42,c,0,88,68]]
 if i==0:
  rows=[[239,329,10,19,21],[268,317,8,21,24],[295,311,5,22,25],[313,305,4,50,33],[333,306,4,73,43],[366,309,5,79,56],[399,310,6,74,63],[434,313,5,63,52],[470,316,4,54,46],[490,313,3,52,43],[518,309,2,60,48],[546,301,1,73,57],[578,294,0,83,64],[598,290,0,88,68],[636,284,0,92,68]]
 else:
  for row,delta in zip(rows,[0,0,5,6,7,10,13,16,12,8,0,0]):row[1]+=delta
 def shape(p,y,a):
  X=p[...,0]-(mid+12)
  p[...,2]+=clip(cos(a))*(17*exp(-((abs(X)-31)/25)**2-((y-sy-67)/31)**2)-3*exp(-(X/9)**2-((y-sy-58)/35)**2))
  p[...,0]+=clip(cos(a))*12*exp(-((y-sy-72)/45)**2)
  return p
 def lining(p,y,a):
  p=shape(p,y,a)
  taper=clip((y-sy-36)/34)
  p[...,2]-=taper*10*cos(a)
  p[...,0]-=taper*6*sin(a)
  return p
 loft(rows[:8],skin,lambda y:(['neck','upperChest'],clip((y-hy-28)/50)),64,88,lining)
 model=PchipInterpolator(np.array(rows)[:,0],np.array(rows)[:,1:])
 def bodice(y,a,off=0):
  x,z,w,d=np.moveaxis(model(y),-1,0)
  p=shape(pack(x+(w+off)*sin(a),y,z+(d+off)*cos(a)),y,a)
  fold=(1.74*sin(.19*y+3*a+1.6*cos(a*3))+1.01*sin(.36*y+7*a))*exp(-((y-hip+96)/53)**2)
  p[...,2]+=fold*cos(a);p[...,0]+=fold*sin(a)
  if i==0:
   p[...,2]+=clip(cos(a))*2.2*sin(4*a+.059*y+1.6*cos(a*3))*exp(-((y-488)/105)**2)
  return p
 a=ring(178);t=np.linspace(0,1,124)[:,None]
 neckline=sy+47+9*cos(5*a)-13*cos(a)
 if i in (0,1):neckline=sy-36+106*clip(abs(sin(a))**2.2)
 if i==0:neckline=298+111*clip(abs(sin(a-.13))**1.22)
 if i==2 or i==3:neckline+=8+10*cos(a*3.1)

 y=neckline+(hip+18-neckline)*t
 surface(bodice(y,a,2.1),dress,bodyWeight(y))
 tube(bodice(neckline,a,2.9)[0],1.05,edge if i else '332831','upperChest',steps=110,sides=8)
 if i<2:
  loft([[sy-48,mid+12,3,23,27],[sy-40,mid+9,3,25,29],[sy-32,mid+4,3,32,31],[sy-25,mid+3,3,33,33]],dress,'upperChest',22,48)
  if i==0:
   for j in [0,1]:
    tube([[293+j*3,285,27],[309+j*3,294,33],[321+j*3,309,36],[327+j*3,318,44]],[.8,2,2,.4],['44312d','a58663'][j],'upperChest',steps=24)
   wisp=[[372,222,72],[354,239,74],[336,252,73],[326,254,71]]
   tube(wisp,[.2,.96,.71,.08],hair,'head',steps=32,sides=8)
  if i==1:
   for j in [-1,1]:tube([[mid+16,sy-16,40],[mid+17+23*j,sy-23,50],[mid+17+32*j,sy-10,46],[mid+17,sy-15,44],[mid+23*j,sy+25,68]],[2,7,9,3,5],'9f2942','upperChest',2)
 if i>=2:
  for sign in (-1,1):
   if sign<0:
    tube([[mid-29,sy+52,64],[mid-42,sy+24,54],[mid-50,sy-5,34],[mid-61,sy-20,14],[mid-56,sy+9,-21],[mid-52,sy+58,-44]],3,dress,'upperChest',1.9)
   for j in range(5):
    u=np.linspace(0,1,26)
    yy=sy+51+j*5+10*sin(3*u+j*.35)
    aa=sign*(.09+j*.06+u*.88)
    tube(bodice(yy,aa,3.8),[.1,1,.65,.1],edge,'upperChest',steps=24,sides=6)
 if i==3:
  def star(center,r,joint):
   for j in range(4):
    a=j*pi/4
    w=np.array([cos(a),sin(a),0])*r*(.58 if j%2 else 1)
    tube([center-w,center,center+w],[.04,r*.14,.04],gold,joint,steps=9,sides=6)
   bead(center,[r*.23]*3,ivory,joint,n=10)
  star(np.array([318,355,98]),13,'upperChest')
  star(np.array([422,493,67]),16,'spine')
  star(np.array([321,159,83]),21,'head')
  for pt in [[143,244,-19],[171,280,-18]]:
   star(np.array(pt),7,'locks')
  for j in range(3):
   u=np.linspace(0,1,16);q=16*u+j*2*pi/3
   tube(pack(272+48*u,196-10*u+4*cos(q),58+4*sin(q)),[1,4,4,.3],gloss if j!=1 else 'a69dbd','head',steps=44)
  for shift in range(4):
   aa=np.linspace(-1.7,1.3,36);yy=hip-49-33*aa+shift*10
   tube(bodice(yy,aa,6),[3,7,7,6,3],['807299','b6a4b8'][shift%2],bodyWeight(yy[:,None]),3,steps=36)
  for j in range(60):
   a=np.array([1.37*sin(j*27)]);y=np.array([sy+63+(hip-sy-69)*((j*.618)%1)])
   bead(bodice(y,a,4.7)[0],[1.6 if j%7==0 else .86]*3,gold,['upperChest','chest','spine','hips'][round(bodyWeight(y)[1][0])],n=8)
 flush('Bodice and collar')
 # Asymmetric slit, woven edging and a fluted train. The front opening increases at the hem.
 v=np.linspace(0,1,144)[:,None];u=np.linspace(0,1,220)[None,:]
 gap=clip((v-.105)*1.82)**1.14
 split=[.72,-.29,-.32,-.29][i]
 a=split+gap*(1.17 if i==0 else .91)+(2*pi-2*gap*(1.17 if i==0 else .91))*u
 w=np.interp(v,[0,.1,.38,.55,.81,1],[88,97,96,102,168,218])
 d=np.interp(v,[0,.15,.46,.74,1],[70,87,94,126,180])
 pleat=(1+v**2*16)*sin(13*a+v*1.7)+v**2*6*cos(21*a+v)
 X=c+(w+pleat)*sin(a)-[120,31,76,55][i]*v**2
 Y=hip+8+v*[473,520,470,506][i]+v**3*(20*sin(7*a)+31*cos(3*a)+48*cos(a))
 Z=(d+pleat)*cos(a)-18*v*v
 # Rear and front skirt panels are lofted through independently measured hem, slit and waist stations.
 if i==0:
  # [height, left contour, right contour, near seam, far seam, front-to-back radius]
  stations=np.array([[598,200,380,365,365,69],[638,184,381,366,366,80],[672,164,381,350,374,88],[709,147,379,322,377,95],[750,131,375,293,373,100],[803,118,367,248,363,101],[850,109,354,210,345,111],[884,78,342,185,334,120],[921,52,332,158,330,128],[949,40,325,145,324,134],[980,53,318,139,318,128],[1011,94,313,130,307,125],[1040,95,307,117,302,119],[1080,139,308,148,299,110],[1110,184,300,189,299,105]])
  # Parameterize the seam from the far edge around the back to the windward panel.
  hem=PchipInterpolator([0,.12,.27,.39,.5,.61,.68,.77,.89,1],[1086,1104,1106,1111,1091,1058,1015,952,969,1013])(u)
  Y=598+(hem-598)*v+v**6*(6*sin(39*u)-3*sin(57*u))
  l,r,near,far,rad=np.moveaxis(PchipInterpolator(stations[:,0],stations[:,1:])(Y),-1,0)
  ce=(l+r)/2;rw=(r-l)*.5
  lo=np.arcsin(np.clip((far-ce)/rw,-1,1));hi=np.arcsin(np.clip((near-ce)/rw,-1,1))
  lo=lo+(pi-2*lo)*clip((Y-690)/130)
  a=lo+u*(2*pi+hi-lo)
  pleat=(1+v**2*9)*sin(11*a+v*1.6)+v**2*3*cos(18*a+v)
  X=ce+(rw+pleat*cos(a)**2)*sin(a)
  Z=(rad+pleat)*cos(a)-8*v*v+15*clip((u-.72)*4)
  Z-=36*exp(-(u/.105)**2)*clip((Y-706)/110)
  X-=17*exp(-((u-.62)/.12)**2)*clip((Y-978)/94)
  Y+=10*exp(-((u-.51)/.12)**2)*clip((Y-991)/86)
 else:
  # Silhouette stations, each row taken from the corresponding cut.
  stations=[None,
   [[577,252,441],[650,251,440],[750,266,424],[836,251,414],[922,187,448],[1020,117,487],[1127,161,450]],
   [[627,289,458],[708,287,457],[780,259,449],[839,113,459],[903,57,501],[968,38,558],[1045,94,522],[1139,150,465]],
   [[606,263,448],[700,262,446],[792,250,431],[870,201,431],[924,85,447],[976,39,468],[1048,67,500],[1128,107,498],[1162,159,460]]][i]
  end=[0,1121,1115,1146][i]
  hem=PchipInterpolator([0,.1,.26,.4,.59,.73,.85,1],[end-13,end-52,end-82,end-76,end-79,end-72,end-39,end])(u)
  Y=hip+8+(hem-hip-8)*v+v**4*12*sin(10*pi*u)
  tab=np.array(stations);ll,rr=np.moveaxis(PchipInterpolator(tab[:,0],tab[:,1:])(Y),-1,0)
  seams=np.array([None,
    [[577,321,321],[616,321,321],[685,305,345],[773,285,375],[847,272,385],[921,221,409],[1020,179,446],[1130,162,454]],
    [[627,347,347],[668,347,347],[765,324,385],[835,300,410],[910,255,427],[995,199,441],[1090,158,456],[1140,146,449]],
    [[606,329,329],[641,329,329],[760,304,382],[865,271,398],[947,211,415],[1037,132,448],[1107,118,452],[1160,145,454]]][i])
  near,far=np.moveaxis(PchipInterpolator(seams[:,0],seams[:,1:])(Y),-1,0)
  rw=.5*(rr-ll);ce=(rr+ll)/2
  lo=np.arcsin(np.clip((far-ce)/rw,-1,1))
  hi=np.arcsin(np.clip((near-ce)/rw,-1,1))
  a=lo+u*(2*pi+hi-lo)
  ll+=clip((100-v*100)/97)**32*(c-87-ll)
  rr+=clip((100-v*100)/97)**32*(c+87-rr)
  X=(ll+rr)/2+((rr-ll)*.5+pleat*cos(a)**2)*sin(a)
  Z=(d+pleat)*cos(a)-18*v*v

 # A sewn join at the hip; taper to the same section on both sides.
 seam=clip(1-v/.06)
 belt=bodice(np.full_like(a,hip+12),a,2.1)
 X=X*(1-seam)+belt[...,0]*seam
 Z=Z*(1-seam)+belt[...,2]*seam
 cloth=pack(X,Y,Z)
 col=rgb(dress)*(.93+.14*cos(13*a+v*1.7))[...,None]
 if i==2:col=col+(rgb('499bc8')-col)*v[...,None]**4
 surface(cloth,col,(['hips','train'],clip((v-.18)*1.16)),False)
 for k in [0,-1]:
  tube(cloth[:,k,:],1.0,edge if i else '241f27',lambda t:(['hips','train'],clip((t-.18)*1.16)),steps=80,sides=8)
 tube(cloth[-1],1.22,edge if i else '4c3933','train',steps=204,sides=8)
 if i==3:
  rng=np.random.default_rng(375)
  for j in range(140):
   h=int(rng.integers(3,90));k=int(rng.integers(1,28))
   if j%2:k=131-k
   p=cloth[h,k]+[0,0,1.4]
   bead(p,[.8,.8,.8] if j%9 else [1.7,1.7,1.7],gold,'hips' if h<45 else 'train',n=8)
   if j%9==0:
    for d in [[0,6,0],[4,0,0]]:
     tube([p-d,p,p+d],[.04,.74,.04],ivory,'hips' if h<45 else 'train',steps=6,sides=5)
 flush('Slit dress and train')
 for side,ankle,dep in [('right',rx,30),('left',tx,-28)]:
  X=c+(-34 if side=='right' else 34);K=kx if side=='right' else tx+14
  Y=ry if side=='right' else ty
  sole=1247 if side=='right' else [1216,1194,1200,1193][i]
  leg=[side+'UpperLeg',side+'LowerLeg',side+'Foot']
  rows=[[hip,X,dep*.24,32,36],[hip+78,X,dep*.6,39,42],[ky-66,K*.7+X*.3,dep,29,34],[ky-12,K,dep,23,26],[ky+7,K,dep,22,25],[ky+62,K*.8+ankle*.2,dep-7,25,30],[Y-46,ankle,dep,15,19],[Y,ankle,dep,13,16],[Y+40,ankle+9,dep+8,16,19],[sole-15,ankle+25,dep+18,11,11]]
  if i!=0:
   if side=='right':
    for row,Xi in zip(rows,[c-28,c-21,kx-9,kx,kx,kx-3,rx-5,rx,rx+10,rx+26]):row[1]=Xi
   else:
    for row,Xi in zip(rows,[c+25,c+26,c+24,c+17,c+12,c+7,tx+9,tx,tx+9,tx+23]):row[1]=Xi
  if i==0:
   if side=='right':
    for row,Xi in zip(rows,[255,246,250,254,253,252,272,277,278,278]):row[1]=Xi
   else:
    for row,Xi in zip(rows,[337,341,335,327,326,327,314,316,322,332]):row[1]=Xi
  loft(rows,['897483','72585a',skin,skin][i],lambda y:(leg,np.interp(y,[ky-25,ky+25,Y-22,Y+18],[0,1,1,2])),76,34)
  shoe=['181927','201e2b','1a3562','343258'][i];sole=1247 if side=='right' else [1216,1194,1200,1193][i]
  if i==0 and side=='right':
   loft([[Y+20,278,dep,15,16],[1193,278,dep+14,21,22],[1214,277,dep+23,25,26],[1232,278,dep+34,19,15],[1246,279,dep+42,1,1]],shoe,leg[-1],31,35)
  else:
   tube([[ankle-6,Y+28,dep],[ankle+2,Y+58,dep+6],[ankle+22,sole-20,dep+22],[ankle+44,sole-11,dep+33],[ankle+65,sole-6,dep+41]],[5,18,21,17,.4],shoe,leg[-1],[8,19,15,10,.4],steps=28,sides=26)
  if i==0 and side=='left':
   a=np.linspace(0,2*pi,64)
   tube(pack(340+37*sin(a),707-5*cos(a)+2*sin(a),dep+45*cos(a)),4,'221e29',leg[0],steps=64)
   for X0 in [344,355]:tube([[X0,698,dep+46],[X0,708,dep+46]],1,'a38986',leg[0],steps=5)
   for Y0 in [698,708]:tube([[344,Y0,dep+46],[355,Y0,dep+46]],1,'a38986',leg[0],steps=5)
  tube([[ankle-6,Y+43,dep],[ankle-8,Y+71,dep],[ankle-6,sole-1,dep]],[8,3,2.6],shoe,leg[-1])
  a=np.linspace(0,2*pi,32);tube(pack(ankle+15*sin(a),Y,dep+17*cos(a)),2.8,shoe,leg[-1],steps=42)
 flush('Stockings and heels')

 # Limb contours use the measured rest-chain lengths. Soft weights at the elbow.
 for side,S,E,H in [('right',np.array([sx,sy,47]),np.array([ex,ey,112]),np.array([wx,wy,178])),('left',np.array([lx,ly,-15]),np.array([ax,ay,22]),np.array([ux,uy,100]))]:
  U=side+'UpperArm';L=side+'LowerArm';hand=side+'Hand'
  # Shoulder girdle blends into the deltoid under the dress straps.
  shoulderPath=[[mid,sy+6,3],[(mid+S[0])*.5,sy+2,S[2]*.55],S+[0,1,0],S+.17*(E-S)]
  tube(shoulderPath,[18,22,23,20],skin,lambda t:(['upperChest',side+'Shoulder',U],np.interp(t,[0,.36,.69,.88,1],[0,.6,1.82,2,2])),[23,23,24,19],steps=32,sides=32)
  def armWeights(t):return ([side+'Shoulder',U,L,hand],np.interp(t,[0,.21,.46,.54,.91,1],[.88,1,1,2,2,2.7]))
  A=E-S;B=H-E
  tube([S-A*.10,S,S+.18*A,S+.46*A,S+.87*A,E,E+.15*B+np.array([0,5 if side=='right' else 4,0]),E+.47*B+np.array([0,6,0]),E+.82*B,H,H+.07*B],
   [4,23.5,24,19.5,16.3,17.1,18.3,16,12,11,7],skin,armWeights,[4,25,23,20,16,16,17.3,15.2,12,10,7],steps=86,sides=36)
  if i==3:
   # Pleated shoulder silk follows both the upper arm and the upper chest.
   for j in range(3):
    if side=='right':
     pts=[[221-6*j,369+19*j,52],[237-6*j,375+16*j,77],[266-4*j,373+12*j,82],[292,365+8*j,86],[316,356,90]]
    else:pts=[[454+5*j,368+14*j,12],[444+4*j,365+11*j,33],[431,361+8*j,46],[420,354,56]]
    tube(pts,[1,7,8,4,.2],['a399bd','f0dac3','b7a3c7'][j],lambda t:([U,'upperChest'],clip(t*1.55)),[.3,2,2,1,.1],steps=30)
    tube(np.asarray(pts)+[0,2,2],.87,ivory,lambda t:([U,'upperChest'],clip(t*1.55)),steps=30,sides=6)
  cp=np.mean([digits[side+t][0] for t in fingers[:4]],0)
  wrist=(cp-H)
  tube([H-B*.05,H,H+.29*wrist,H+.65*wrist,H+.89*wrist,cp+.06*wrist,cp+.20*wrist],
       [7,11,13,15.2,15,10.5,.4],skin,hand,[6,10.5,10,9,7.8,5,.3],steps=34,sides=32)
  # Blend each metacarpal into the palm with a shallow tendon relief.
  for ray in range(4):
   root=np.array(digits[side+fingers[ray]][0])
   d=root-H
   tube([H+.1*d,H+.46*d,H+.83*d,root,root+.23*(np.array(digits[side+fingers[ray]][1])-root)],
        [3.2,5.3,5.5,5.1,3.8],skin,hand,[4,7.6,6.6,5.5,3.7],steps=18,sides=14)
  for j,key in enumerate(fingers):
   k=side+key;path=np.array(digits[k]);chain=[hand,k+'Proximal',k+'Intermediate',k+'Distal']
   linePts=[path[0]*.53+.47*(H if j==4 else cp),*path,path[-1]+unit(path[-1]-path[-2])*2.4]
   tube(linePts,np.array([3.8,5.1,4.45,3.85,4,3.3,3.5,2.9,.05])*(1.12 if j==4 else .89 if j==3 else 1),skin,lambda t:(chain,np.interp(t,[0,.2,.4,.6,.77],[0,.8,1.7,2.6,3])),steps=26,sides=14)
   if j!=4:
    tip=path[-1]*.8+path[-2]*.2
    bead(tip+[0,0,2.2],[2.2,3.05,1.05],'f2bcae',k+'Distal',n=12)
  flush(side+' arm and articulated fingers')
 # Violin. Arched spruce plates, inset ribs, purfling, ebony fittings, bridge and strings.
 wood=['303c4c','aa5233','275da0','e6d3ac'][i];rib=['192232','673121','172e63','9d8271'][i]
 nut='211c2b';vi='instrument'
 pitch=[.12,.14,.12,.17][i]
 def violin(x,y,z):
  x,y,z=map(np.asarray,(x,y,z))
  left=[318,346,375,359][i];right=[666,666,670,670][i]
  along=np.interp(x,[-100,-90,0,86,165,211,235],[left-8,left+4,bx,[514,545,562,553][i],[609,615,632,628][i],right,right+24])
  # Lower rib depth on the reference axis, the fingerboard extends toward the far wrist.
  midline=np.interp(x,[-100,0,86,130,165,211,235],[[320,240,336,299][i],[326,249,343,303][i],[333,259,350,312][i],[335,266,357,323][i],[342,270,363,332][i],[364,290,381,356][i],[368,294,388,363][i]])
  return pack(along-.095*y,midline+[.38,.575,.62,.62][i]*y-.65*z+np.interp(x,[-96,0,86,165,211],[4,6,5,4,4]),102.8+.853*y+.52*z+.018*x)

 # x along the strings, y across the plate and z normal to the soundboard
 length=[.96,1.02,1,.99][i]
 widths=PchipInterpolator([-96,-92,-80,-63,-47,-30,-24,-20,-10,0,9,16,20,32,49,66,79,86],[.1,20,37,48,49,44,44,34,28,27,30,39,36,39,40,36,26,.1])
 def shell(rad,Z,col):
  a=ring(176);x=-5-91*cos(a);y=widths(x)*np.sign(sin(a));y[:,[0,88]]=0
  r=np.array(rad)[:,None];z=np.array(Z)[:,None]
  surface(violin((-5+(x+5)*r)*length,r*y,z),col,vi)
 shell([.01,.5,.92,1,1,.92,.5,.01],[-22,-21,-19,-18,-15,-15,-15,-15],wood)
 shell([.978,.978],[-16,11],rib)
 rv=np.linspace(.005,.99,46)
 shell([.97,1,1,*rv[::-1]],[10,10,13,*(19.5-5.5*rv[::-1]**2)],wood)
 for z in [12,-17]:
  for sign in (-1,1):
   x=np.linspace(-95.9,85.9,105)
   tube(violin(x*length,sign*widths(x)*.99,z),.91,edge,vi,steps=135,sides=6)
 for sign in [-1,1]:
  x=np.linspace(-93,83,106)
  tube(violin(x*length,sign*widths(x)*.91,15.4),.84,nut,vi,steps=116,sides=7)
  pp=np.array([[-26,21],[-25,24],[-20,24],[-15,21],[-4,17],[7,16],[11,14],[10,12],[7,12]])
  tube(violin(pp[:,0],sign*pp[:,1],20.0),[2,1.3,1.25,1.5,1.2,1,1.9],nut,vi,steps=35)
  for x,y in [(-26,21),(7,12)]:bead(violin(x,sign*y,19),[2.2]*3,nut,vi,n=10)
 def rail(xs,widths,heights,z,color):
  u=np.linspace(xs[0],xs[-1],45)[:,None];a=ring(26)
  w=PchipInterpolator(xs,widths)(u);d=PchipInterpolator(xs,heights)(u)
  shape=lambda q:np.sign(q)*abs(q)**.55
  surface(violin(u,w*shape(sin(a)),z+d*shape(cos(a))),color,vi)
 rail([68,86,158,193,211],[17,11,7,9,6],[9,9,7,9,7],6,wood)
 rail([19,28,95,162,165],[12,14,11,7,7],[1,3,4,3,2],21,nut)
 rail([-88,-70,-41,-34],[4,8,13,12],[1,3,4,1],22,nut)
 for sign in [-1,1]:
  tube(violin([ -6,-7,-5,-3],np.array([13,9,7,.1])*sign,[17,24,30,31]),[2,2.5,2,2],ivory,vi)
  bead(violin(-6,sign*6,25),[1.9,2,2],rib,vi,n=10)
 for j in range(4):
  sign=(-1)**j
  q=(j-1.5)
  tube(violin([-50,-6,25,161,182],[q*5.7,q*5.5,q*4.8,q*3.1,q*2.7],[26,31,30,25,13]),.41,ivory,vi,steps=33,sides=6)
  x=172+j*9
  tube(violin([x,x,x,x],np.array([-10,10,17,21])*sign,[9,9,9,9]),[1.9,2.2,2,4.5],nut,vi)
  bead(violin(x,sign*21,9),[4,5,4],nut,vi,n=10)
 a=np.linspace(0,4.7*pi,66);r=np.linspace(14,1,len(a))
 tube(violin(211+r*sin(a),8,10+r*cos(a)),[5,4,3],wood,vi,steps=86)
 bead(violin(210,0,9),[12,11,10],rib,vi)
 bead(violin(-69,-20,22),[21,8,16],nut,vi)
 flush('Violin • carved plates strings pegs and fittings')



 while len(buf)%4:buf.append(0)
 doc['buffers']=[dict(byteLength=len(buf))]
 js=json.dumps(doc,separators=(',',':')).encode()
 js+=b' '*(-len(js)%4)
 glb=struct.pack('<4sIIII',b'glTF',2,28+len(js)+len(buf),len(js),0x4e4f534a)+js+struct.pack('<II',len(buf),0x004e4942)+buf
 (out/(name+'.glb')).write_bytes(glb)
 (out/(name+'.js')).write_text("document.currentScript.payload='"+base64.b64encode(glb).decode()+"';",encoding='ascii')
 print(name,nb,sum(doc['accessors'][m['primitives'][0]['indices']]['count']//3 for m in doc['meshes']),len(glb))
for i in range(4):build(i)
