import numpy as np, cv2 as cv, sys, json,base64,struct
from scipy.spatial import Delaunay
from scipy.ndimage import distance_transform_edt
from pathlib import Path
# Usage: python concert_models.py <wallpaper folder> <folder containing cut_*.png> [output folder]
# Build-time only: NumPy, OpenCV, SciPy. The wallpaper needs only the local JS files.
import re
assets=(Path(sys.argv[1])/'assets.js').read_text(encoding='utf8')
ref=Path(sys.argv[2])
out=Path(sys.argv[3]) if len(sys.argv)>3 else Path(sys.argv[1])/'models' 
out.mkdir(exist_ok=True)
names='shinkai hitagi deepseek gemini'.split()
# Landmarks in the reference camera, x right, y down, depth toward camera
data=[
[165,300,590, [344,230,384,266], [235,332,145,388,265,362,309,386,405,318], [368,352,428,435,531,365,550,316], [275,860,277,1120,316,1105],
'288 258 313 245 335 289 353 301 401 298 430 170 320 144 239 223 249 270',
'318 310 344 298 413 296 616 313 705 338 693 410 605 391 590 346 519 336 517 370 436 369 433 354 401 350 370 364 320 357',
'514 387 524 356 544 334 546 309 575 313 590 330 578 352 536 386',
'364 349 388 348 460 399 520 352 542 377 436 466 383 421',
'0 0 0 1 1 1',
'366 637 303 735 281 766 230 825 235 887 227 952 261 1108 241 1260 410 1260 400 714',
'231 825 179 920 129 1018 53 974 34 1136 240 1150 259 1116 227 943'],
[58,343,569,[345,142,401,186],[251,279,182,405,311,395,366,411,442,254],[398,295,479,405,562,322,565,255],[353,843,388,1120,284,1092],
'240 180 295 194 316 179 343 212 374 225 397 204 459 199 455 48 262 33',
'344 247 354 225 375 223 399 201 574 226 699 255 691 332 616 287 545 267 544 306 466 306 463 285 421 283 413 295 373 314 345 289',
'544 335 557 299 568 282 557 250 596 246 616 264 601 297 568 335',
'402 296 428 280 482 373 554 316 574 332 482 441 425 386 431 350',
'306 154 306 221 291 249 238 254 234 286 259 352 301 442 255 541 245 594 0 602 0 145',
'321 618 292 741 317 819 273 1078 239 1101 244 1257 467 1261 413 1106 382 883 374 789',
'291 744 249 861 177 1025 140 1192 460 1174 437 1033 395 886 375 787'],
[171,375,619,[381,245,425,285],[280,369,225,484,346,484,397,501,473,347],[425,389,494,485,563,414,575,349],[374,877,393,1134,325,1103],
'274 280 330 280 346 272 376 303 400 321 437 301 465 175 311 148',
'371 340 381 318 404 320 421 298 575 319 702 353 698 408 634 393 626 373 562 362 560 397 468 397 464 380 436 379 425 388 397 405 375 380',
'548 423 561 382 575 367 566 342 609 341 622 356 606 393 573 424',
'431 387 450 383 496 461 557 403 580 421 496 523 445 466 454 439',
'341 247 333 327 312 355 277 352 272 401 299 443 330 524 293 579 0 580 0 238',
'347 668 318 777 345 855 310 1094 279 1125 287 1260 469 1261 419 1125 403 883 399 807',
'317 776 257 899 189 1020 131 979 98 1057 260 1113 440 1106 471 990 421 886 400 804'],
[117,355,598,[357,197,412,246],[257,340,209,452,335,453,389,472,449,312],[418,354,482,455,564,382,578,317],[362,870,371,1137,302,1100],
'238 209 301 233 324 232 358 268 390 280 424 264 464 127 280 94',
'357 302 366 278 390 279 410 260 574 284 700 326 699 396 631 364 621 341 555 327 553 363 477 362 472 342 436 343 427 352 398 366 361 344',
'545 398 564 352 576 336 571 309 609 308 625 328 605 363 575 399',
'422 352 443 346 485 425 557 375 583 394 486 491 435 429 444 402',
'323 202 309 271 313 313 271 315 211 422 273 400 313 488 272 556 257 641 263 771 0 899 0 192',
'330 639 304 765 326 832 284 1082 245 1116 251 1256 456 1259 400 1136 388 906 394 859 383 780',
'304 763 260 873 202 955 98 1065 174 1085 190 1161 450 1142 423 967 392 840']]
def poly(s):
 a=np.zeros((1280,720),np.uint8)
 cv.fillPoly(a,[np.fromstring(s,dtype=np.int32,sep=' ').reshape(-1,2)],1)
 return a.astype(bool)
def expand(a,n):return cv.dilate(a.astype('uint8'),cv.getStructuringElement(cv.MORPH_ELLIPSE,(2*n+1,2*n+1))).astype(bool)
def clip(a):return np.clip(a,0,1)
def build(i):
 name=names[i]
 top,c,hip,(hx,hy,nx,ny),(sx,sy,ex,ey,wx,wy,gx,gy,bx,by),(lx,ly,ax,ay,ux,uy,fx,fy),(kx,ky,rx,ry,tx,ty),*lines=data[i]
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
 bone('head','neck',hx,hy,14)
 bone('locks','head',hx-30,hy+55,-45)
 bone('train','hips',c,hip+125,-60)
 for side,(X,Y) in zip(['left','right'],[[(347,1215),(278,1246)],[(322,1194),(428,1246)],[(360,1199),(433,1246)],[(337,1193),(419,1246)]][i]):
  bone(side+'Sole','hips',X,Y,0)
 bone('instrument','upperChest',bx,by,91)
 bone('contact','instrument',bx,by,119)
 bone('grip','upperChest',gx,gy,176)
 fingers=['Index','Middle','Ring','Little','Thumb']
 for side,X,Y,E,F,W,H,Z,U,V in [('right',sx,sy,ex,ey,wx,wy,47,112,178),('left',lx,ly,ax,ay,ux,uy,-15,22,100)]:
  bone(side+'Shoulder','upperChest',(X+c)/2,Y+4,0)
  bone(side+'UpperArm',side+'Shoulder',X,Y,Z)
  bone(side+'LowerArm',side+'UpperArm',E,F,U)
  bone(side+'Hand',side+'LowerArm',W,H,V)
  for f,t in enumerate(fingers):
   parent=side+'Hand'
   for j,part in enumerate(['Proximal','Intermediate','Distal']):
    if side=='right': x,y,z=gx+10-9*f+5*j,gy-21+10*j,190
    else:x,y,z=fx+11*f+6-3*j,fy+26-10*j,119
    if f==4:x,y,z=W+11+j*6,H+8 if side=='right' else H-9*j,V-6
    bone(side+t+part,parent,x,y,z);parent=side+t+part
  X,Y=(rx,ry) if side=='right' else (tx,ty)
  bone(side+'UpperLeg','hips',c+(-32 if side=='right' else 32),hip,0)
  bone(side+'LowerLeg',side+'UpperLeg',kx if side=='right' else tx+14,ky,34 if side=='right' else -34)
  bone(side+'Foot',side+'LowerLeg',X,Y,32 if side=='right' else -32)
 nb=len(nodes)
 doc=dict(asset=dict(version='2.0',generator='DeskPilot | Concert atelier'),scene=0,scenes=[dict(nodes=[0],extras=dict(concert=name))],nodes=nodes,meshes=[],materials=[],textures=[],images=[],accessors=[],bufferViews=[])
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
 def layer(n):
  if n=='cut':
   raw=(ref/('cut_'+name+'.png')).read_bytes()
  else:
   section=assets.split("'"+name+"': {",1)[1]
   raw=base64.b64decode(re.search(n+r": 'data:image/png;base64,([^']+)'",section)[1])
  im=cv.imdecode(np.frombuffer(raw,np.uint8),-1)
  return im,im[:,:,3]>65
 base,a=layer('base')
 head,violin,hand,arm,hair,legs,inner=map(poly,lines)
 hand &= a;violin &= a&~hand;head &= a&~violin
 arm &= a&~(violin|hand|head)
 hair &= a&~(head|violin|hand|arm)
 legs &= a;inner &= a&~legs
 body=a&~(head|violin|hand|arm|hair|legs|inner)
 Y,X=np.mgrid[:1280,:720]
 def clean(m,minsize=80):
  _,labels,stats,_=cv.connectedComponentsWithStats(m.astype('uint8'))
  return m&(stats[labels,4]>=minsize)
 def grow(m,n,under):
  return m|(expand(m,n)&under)
 def pad(mask,x,y,r):
  return mask|((X-x)**2+(Y-y)**2<r*r)
 # Discard narrow slivers outside the garment, assign them to nearby features.
 def largest(m):
  count,labels,stats,_=cv.connectedComponentsWithStats(m.astype('uint8'))
  return labels==(1+np.argmax(stats[1:,4]))
 rightEdge=[384,425,449,441][i]
 # Trace loose strands and the star gown's train separately from the arm.
 if i in (1,3):
  strands=poly('417 375 425 373 443 403 470 438 503 524 469 550 439 536 420 466 416 439' if i==1 else '430 436 451 451 469 487 515 565 508 688 448 704 452 612 446 562 427 499')
  extra=body&strands
  hair|=extra;body&=~extra
 outer=body&(X>rightEdge)&(Y<ay+20)
 violin|=outer&(Y<fy+45)&(X>ux+44)
 arm|=outer&(Y>=fy+45)&(X<ux)
 body&=~outer
 if i==0:
  head|=body&(Y<266)&(X<312)
  body&=~head
 body=largest(body)
 arm=largest(arm)
 original={'Silk':body,'Locks':hair,'Lining':inner,'Legs':legs,'LeftArm':arm,'Instrument':violin,'StringsHand':hand}
 # Extend seam allowances behind occluders, retaining the original UV boundary.
 hair=grow(hair,35,(head|body)&(Y<sy+125))
 hair=grow(hair,16,body)
 arm=grow(arm,10,hand|violin|body)
 arm=pad(arm,ux,uy,8)&a
 hand=grow(hand,4,original['LeftArm'])
 body=grow(body,12,head|violin)
 body=grow(body,3,original['LeftArm']|original['Locks'])
 body=grow(body,16,violin&(X<c+76))
 inner=grow(inner,26,legs|body)
 legs=grow(legs,13,body)
 # Bridge the fingerboard under the fingertips in the instrument's local frame.
 x1,y1,x2,y2=[(516,329,615,342),(542,256,627,271),(548,349,638,366),(545,314,635,334)][i]
 bridge=(X>=x1)&(X<=x2)&(abs(Y-y1-(X-x1)*(y2-y1)/(x2-x1))<=7)
 violin=largest(violin|bridge)
 body=clean(body,100)
 arm=largest(arm)
 # contour samples and staggered interior rings on each side of the volume
 def mesh(n,mask,joint,center,radius,step,im=base):
  m=mask.astype('uint8')
  contours,_=cv.findContours(m,cv.RETR_LIST,cv.CHAIN_APPROX_NONE)
  edges=[q[::2,0] for q in contours if len(q)>6]
  if not edges:return
  x0,y0,w,h=cv.boundingRect(m)
  dt=cv.distanceTransform(m,cv.DIST_L2,5)
  yy,xx=np.mgrid[y0:y0+h:step,x0:x0+w:step];xx+=((yy-y0)//step%2)*(step//2)
  sel=dt[yy,xx]>step*.55
  P=np.unique(np.vstack(edges+[np.c_[xx[sel],yy[sel]]]),axis=0)
  tri=Delaunay(P).simplices
  mid=P[tri].mean(1).round().astype(int)
  tri=tri[mask[mid[:,1],mid[:,0]]]
  # discard bridges over negative space between hair tips
  for k in range(3):
   q=np.rint((P[tri[:,k]]+P[tri[:,k-1]])*.5).astype(int)
   tri=tri[expand(mask,1)[q[:,1],q[:,0]]]
  ids,tri=np.unique(tri,return_inverse=True);tri=tri.reshape(-1,3)
  P=P[ids];x,y=P.T;N=len(P)
  d=dt[y,x];r=radius
  thick=r*np.sqrt(1-(1-clip((d-.7)/r))**2)
  z=np.broadcast_to(center(x,y) if callable(center) else center,(N,)).copy().astype(float)
  relief=np.zeros(N)
  def bump(X,Y,u,v):return np.exp(-((x-X)/u)**2-((y-Y)/v)**2)
  lum=cv.cvtColor(im[:,:,:3],cv.COLOR_BGR2GRAY).astype('f')
  detail=(cv.GaussianBlur(lum,(0,0),1.3)-cv.GaussianBlur(lum,(0,0),6))[y,x]
  if n=='Portrait':
   relief=11*bump(nx-5,ny,7,9)+7*bump(nx-10,ny-10,6,16)-4*bump(nx-19,ny-24,12,6)+5*bump(nx-26,ny-3,17,11)+3*bump(nx-13,ny+13,9,4)+detail*.037
   relief+=4*np.sin(.18*x+.09*y)*clip((hy-y)/38)
  if n in ('Silk','Lining','Locks'):
   u=clip((y-hip)/490)
   relief=(3+u*13)*np.sin(.069*x+.013*y+1.6*np.sin(y*.014))+detail*.11
   if n=='Silk':
    relief+=20*bump(c+39,sy+76,46,46)+13*bump(c-25,sy+77,50,45)
    thick*=1-.71*u
   if n=='Locks':relief+=6*np.sin(.105*x+.06*y)
  if n=='Legs':z+=28*np.tanh((x-np.interp(y,[700,870,1100],[c-35,c-17,(rx+tx)/2]))/12)*(1 if i else -1)
  # Let cross sections converge at their outside contour.
  thick=np.minimum(thick,.55+1.48*(d-1))
  if n=='Silk':
   thick=np.minimum(thick,1.08*d)
  if n=='Locks':
   thick*=.7
   z+=52*clip((hy+100-y)/60)
  relief*=clip((d-1)/5)
  front=z+thick+relief;back=z-thick
  if n=='Portrait':
   # Smooth cranial dome, orbit, cheek, chin and nasal ridge. Keep the
   # facial profile forward near the silhouette instead of pinching it.
   u=(x-hx)/([62,82,75,82][i]);v=(y-hy)/([70,91,84,86][i])
   dome=np.sqrt(clip(1-u*u*.83-v*v*.82))
   face=clip((x-hx+40)/36)*clip((y-hy+36)/26)
   front=21+49*dome+relief*.59+face*(10+12*u)
   back=front-(3+102*dome)*clip((d+.1)/31)
   front-=np.maximum(0,(19-d)*.48)
   back=np.minimum(front-1,back)
  if n=='Silk':
   front+=17*clip((y-hip)/84)
   back-=2
   front-=10*clip((sy+80-y)/74)
   back=np.minimum(back,front-1)
  if n=='Sleeve':
   if i==3:
    front+=16*clip((422-y)/65)
    back-=21*clip((422-y)/65)
  if n=='LeftArm':
   front+=8
  if n=='Locks':
   front+=16*clip((sy-y)/75)
  if n=='BowHand':front+=3
  if n=='Instrument':front+=detail*.025
  v=np.c_[np.tile(x-c,2),np.tile(1247-y,2),np.r_[front,back]]*scale
  e=np.vstack([tri[:,[j,(j+1)%3]] for j in range(3)])
  _,ind,cnt=np.unique(np.sort(e,axis=1),axis=0,return_counts=True,return_index=True)
  A,B=e[ind[cnt==1]].T
  T=np.vstack([tri[:,::-1],tri+N,np.c_[A,B,A+N],np.c_[B,B+N,A+N]])
  normal=np.zeros_like(v)
  f=np.cross(v[T[:,1]]-v[T[:,0]],v[T[:,2]]-v[T[:,0]])
  for j in range(3):np.add.at(normal,T[:,j],f)
  norm=np.linalg.norm(normal,axis=1);normal[norm<1e-12]=[0,0,1];normal/=np.linalg.norm(normal,axis=1)[:,None]
  # bake separate texture islands with nearest edge padding
  sl=np.s_[y0:y0+h,x0:x0+w]
  crop=im[sl][:,:,:3].copy();valid=original.get(n,mask)[sl]&(im[sl][:,:,3]>140)
  if n=='LeftArm' or n=='StringsHand':
   valid &= (im[sl][:,:,2]>95)
  if n=='Instrument':
   ys,xs=np.where(bridge)
   srcy=np.rint(ys-(xs-x1)*(y2-y1)/(x2-x1)).astype(int)
   crop[ys-y0,xs-x0]=im[srcy,x1-3,:3]
   valid|=bridge[sl]
  nearest=distance_transform_edt(~valid,return_distances=False,return_indices=True)
  crop=crop[tuple(nearest)]
  # Reduce streaks in resampled seam margins.
  blur=cv.GaussianBlur(crop,(0,0),3)
  crop[~valid]=blur[~valid]
  uv=(P-[x0-.5,y0-.5])/[w,h];rear=uv.copy()
  if n=='Portrait':
   rear[:,0]=.44+.18*np.sin(x*.025);rear[:,1]=.12+.15*uv[:,1]
  mat=len(doc['materials'])
  doc['images'].append(dict(bufferView=view(cv.imencode('.png',crop)[1].tobytes()),mimeType='image/png'))
  doc['textures'].append(dict(source=mat))
  doc['materials'].append(dict(name=n,pbrMetallicRoughness=dict(baseColorTexture=dict(index=mat),metallicFactor=0,roughnessFactor=.85)))
  J=np.zeros((N,4),int);W=np.zeros((N,4));W[:,0]=1;J[:,0]=bones[joint]
  def blend(one,two,u):
   J[:,0]=bones[one];J[:,1]=bones[two];W[:,1]=clip(u);W[:,0]=1-W[:,1]
  if n=='Sleeve':
   # Blend the deltoid into the clavicle. Crease at the elbow follows the forearm.
   blend('upperChest','rightUpperArm',.5+(sx-x)*.011+(y-sy)*.007)
  if n=='Silk':
   stops=[sy+45,sy+108,hip-68,hip,hip+376]
   t=np.interp(y,stops,range(5));lo=np.minimum(t.astype(int),3)
   keys=np.array([bones[j] for j in ['upperChest','chest','spine','hips','train']])
   J[:,0]=keys[lo];J[:,1]=keys[lo+1];W[:,1]=t-lo;W[:,0]=1-W[:,1]
  if n=='Locks':blend('head','locks',(y-hy-50)/220)
  if n=='Legs':
   right=(x>np.interp(y,[700,870,1100],[c-35,c-17,(rx+tx)/2]))==(i!=0)
   for side,sel in [('right',right),('left',~right)]:
    J[sel,0]=np.array([bones[side+k] for k in ['UpperLeg','LowerLeg','Foot']])[np.digitize(y[sel],[ky,ry])]
  if n=='LeftArm':blend('leftUpperArm','leftLowerArm',((x-ax)+16)/32)
  if n in ['BowHand','StringsHand']:
   R=n=='BowHand';side='right' if R else 'left'
   finger=np.clip(np.rint((gx+15-x+(y-gy)*.38)/9 if R else (x-fx-1+(y-fy)*.39)/11),0,3).astype(int)
   u=(y-gy+25)/10 if R else (fy+32-y)/10
   thumb=((x<gx-20)&(y>gy-11)) if R else ((x<fx)&(y<fy+29))
   finger[thumb]=4
   keys=np.array([[bones[side+'Hand']]+[bones[side+t+k] for k in ['Proximal','Intermediate','Distal']] for t in fingers])
   u=clip(u/3)*3;lo=np.minimum(u.astype(int),2)
   J[:,0]=keys[finger,lo];J[:,1]=keys[finger,lo+1];W[:,1]=u-lo;W[:,0]=1-W[:,1]
  J[W<1e-8]=0
  attrs=dict(POSITION=acc(v,limit=True),NORMAL=acc(normal),TEXCOORD_0=acc(np.vstack([uv,rear])),JOINTS_0=acc(np.tile(J,(2,1)),'B'),WEIGHTS_0=acc(np.tile(W,(2,1))))
  doc['meshes'].append(dict(name=n,primitives=[dict(attributes=attrs,indices=acc(T.reshape(-1,1),'I'),material=mat)]))
  doc['scenes'][0]['nodes'].append(len(nodes));nodes.append(dict(name=n,mesh=mat,skin=0))
  return len(T)

 def ramp(x1,y1,z1,x2,y2,z2):
  return lambda x,y:z1+(z2-z1)*clip(((x-x1)*(x2-x1)+(y-y1)*(y2-y1))/((x2-x1)**2+(y2-y1)**2))
 mesh('Portrait',head,'head',24,64,3)
 mesh('Silk',body,'hips',lambda x,y:10+42*clip((y-hip+40)/190),62,5)
 mesh('Lining',inner,'train',-79,19,6)
 mesh('Legs',legs,'hips',0,33,4)
 mesh('Locks',hair,'locks',-62,33,4)
 mesh('Instrument',violin,'instrument',91,25,3)
 mesh('LeftArm',arm,'leftUpperArm',lambda x,y:np.interp(x,[lx,ax,ux],[-15,22,111]),20,3)
 mesh('StringsHand',hand,'leftHand',124,11,2)
 for key,n,j,z,r in [('upperArm','Sleeve','rightUpperArm',ramp(sx,sy,47,ex,ey,112),23),('forearm','Forearm','rightLowerArm',ramp(ex,ey,112,wx,wy,178),18),('hand','BowHand','rightHand',188,11),('cuff','Chiffon','rightUpperArm',ramp(sx,sy,73,ex,ey,138),6)]:
  if key=='cuff':continue
  im,m=layer(key)
  original[n]=m.copy()
  if key=='forearm':
   # Trace the visible forearm from the approved original, allowing overlap at both joints.
   im,_=layer('cut')
   line=['121 390 136 372 155 364 197 361 226 355 254 348 272 352 274 369 251 371 217 384 177 403 148 408 125 405',
   '167 406 180 395 193 387 213 386 238 388 273 387 312 381 322 402 296 407 266 416 222 429 180 432 166 428',
   '208 491 220 478 233 472 247 472 269 476 300 477 345 470 358 492 332 492 305 498 265 511 220 512 207 508',
   '193 469 208 455 222 448 239 447 265 450 294 448 338 440 346 465 318 468 271 481 229 491 196 491 191 485'][i]
   m=poly(line)&(im[:,:,3]>65)
   original[n]=m.copy()
  if key=='upperArm' and i==3:
   im,_=layer('cut')
   m=poly('192 464 211 411 205 417 222 365 231 364 240 337 250 319 264 311 277 310 295 318 313 357 292 383 264 403 235 459 201 480')
   m &= im[:,:,3]>65
   original[n]=m.copy()
  if key=='upperArm':
   m=pad(m,ex,ey,16)
   if i in (2,3):
    m|=poly('211 478 220 468 244 461 227 504 209 501' if i==2 else '193 464 204 436 225 435 209 481 194 483')
  if key=='forearm':m=pad(pad(m,ex,ey,15),wx,wy,12)
  if key=='hand':m=pad(m,wx+6,wy,12)
  mesh(n,m,j,z,r,2 if key=='hand' else 3,im)
 while len(buf)%4:buf.append(0)
 doc['buffers']=[dict(byteLength=len(buf))]
 js=json.dumps(doc,separators=(',',':')).encode()
 js+=b' '*(-len(js)%4)
 glb=struct.pack('<4sIIII',b'glTF',2,28+len(js)+len(buf),len(js),0x4e4f534a)+js+struct.pack('<II',len(buf),0x004e4942)+buf
 (out/(name+'.glb')).write_bytes(glb)
 (out/(name+'.js')).write_text("document.currentScript.payload='"+base64.b64encode(glb).decode()+"';",encoding='ascii')
 print(name,nb,sum(doc['accessors'][m['primitives'][0]['indices']]['count']//3 for m in doc['meshes']),len(glb))
for i in range(4):build(i)
