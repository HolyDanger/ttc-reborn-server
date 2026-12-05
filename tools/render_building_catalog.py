"""Render original APK building meshes for local identification only.
No APK, game process or save is modified. Images stay ignored in .tools.
These are diagnostic projections, not game cameras or distributable assets.
"""
from pathlib import Path
from io import BytesIO
import argparse,hashlib,re,struct,sys,zipfile
ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/".tools/review-python"))
import numpy as np
from PIL import Image,ImageDraw
import texture2ddecoder

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    group=parser.add_mutually_exclusive_group()
    group.add_argument("--special",action="store_true",help="Render Laboratory/Prank School/Air Defense for campaign identification")
    group.add_argument("--treehouses",action="store_true",help="Render all ten original enemy Treehouse levels")
    args=parser.parse_args()
    apk=ROOT/"talking-tom-camp-1-8-16 (1).apk"
    assert hashlib.sha256(apk.read_bytes()).hexdigest()=="768c7c2eb59f57e6e190c4778713dcdb1e728b92b47aa118a3e248309b2c72c3"
    packs={}
    with zipfile.ZipFile(apk) as z:
        for n in ["Prefab","Mesh","Texture"]:
            with zipfile.ZipFile(BytesIO(z.read("assets/Zip/"+n+".zip"))) as p:
                packs[n]=zipfile.ZipFile(BytesIO(p.read(n+".pkg")))
    def texture(n):
        raw=packs["Texture"].read("ResolutionIndependent/"+n+".pvr")
        magic,flags,fmt,space,kind,h,w,d,s,f,m,meta=struct.unpack_from("<IIQ9I",raw)
        assert magic==0x03525650 and fmt==6 and d==s==f==1
        b=texture2ddecoder.decode_etc1(raw[52+meta:],w,h)
        return np.asarray(Image.frombytes("RGBA",(w,h),b,"raw","BGRA"))
    names=["treehouse_lvl01_e","treehouse_lvl02_e","energystorage_lvl01_e",
           "energystorage_lvl02_e","candystore_lvl01","candystore_lvl02","treehouse_lvl03_e","energystorage_lvl03_e"]
    out=ROOT/".tools/building-catalog";out.mkdir(exist_ok=True)
    if args.special:
        names=[f"{kind}_lvl{level:02d}_e" for kind in ("laboratory","prankschool","airdefense") for level in (1,2,3)]
    if args.treehouses:
        names=[f"treehouse_lvl{level:02d}_e" for level in range(1,11)]
    sheet=Image.new("RGB",(1200,320*((len(names)+2)//3)),"#eef1e9")
    for slot,n in enumerate(names):
        prefab=packs["Prefab"].read(n+".prefabc")
        ss=[x.decode() for x in re.findall(rb"[A-Za-z0-9_/.-]{5,}",prefab)]
        mesh=next(x for x in ss if x.endswith(".mesh") and "shad" not in x.lower().split(".")[0].split("_")[:2] and not x.startswith("shad_"))
        if args.special and n.startswith("prankschool"):
            # Static walls / bind-pose fence isolate the target-covered structure.
            # This is a partial-model diagnostic, not the assembled animated prefab.
            mesh=next(x for x in ss if x.endswith(".mesh") and ("walls" in x or "fence_lvl" in x))
        # Some main storage names contain 'allshad'; they remain main meshes.
        tex=next(x for x in ss if x.endswith("_txt"))
        if n=="treehouse_lvl04_e":
            # The first prefab mesh/material is a transparent overlay, not the house.
            mesh="th_lvl04_test_treehous_lvl4_mesh.mesh"
            tex="treehouse_lvl4_txt"
        raw=packs["Mesh"].read(mesh)
        stride,streams=struct.unpack_from("<II",raw,0x40)
        nv,ni=struct.unpack_from("<II",raw,0x6c)
        assert stride in (20,28,32,40,48,60)
        xyz=np.array([struct.unpack_from("<3f",raw,0xcc+i*stride) for i in range(nv)])
        # Mesh header contains streams four-byte descriptors: kind, count, bytes, flags.
        descriptors=[struct.unpack_from("<4B",raw,8+i*4) for i in range(streams)]
        assert sum(desc[2] for desc in descriptors)==stride
        offset=0;uv_offsets=[]
        for kind,count,size,flags in descriptors:
            if kind==4 and count==2 and size==8:uv_offsets.append(offset)
            offset+=size
        use_second=any(shader in ss for shader in ("texuv2.vert","skinuv2.vert"))
        uv_offset=uv_offsets[1] if use_second and len(uv_offsets)>1 else uv_offsets[0]
        uv=np.array([struct.unpack_from("<2f",raw,0xcc+i*stride+uv_offset) for i in range(nv)])
        assert np.isfinite(uv).all() and np.abs(uv).max()<2
        ix=np.frombuffer(raw,dtype="<u2",offset=0xcc+nv*stride,count=ni).reshape(-1,3)
        assert ix.max()<nv
        bb=struct.unpack_from("<8f",raw,0x48)
        assert np.allclose(xyz.min(0),bb[:3],atol=.001) and np.allclose(xyz.max(0),bb[4:7],atol=.001)
        color=texture(tex)
        x,y,z=xyz.T
        xy=np.column_stack(((x-z)*.7071,(x+z)*.33-y*.9))
        scale=min(350/np.ptp(xy[:,0]),240/np.ptp(xy[:,1]))
        xy=(xy-xy.min(0))*scale;xy[:,0]+=(400-np.ptp(xy[:,0]))/2;xy[:,1]+=15
        depth=x+z+y*.7333
        canvas=np.full((320,400,3),(238,241,233),dtype=np.uint8)
        zb=np.full((320,400),-np.inf)
        for tri in ix:
            p=xy[tri];left=max(0,int(np.floor(p[:,0].min())));right=min(399,int(np.ceil(p[:,0].max())))
            top=max(0,int(np.floor(p[:,1].min())));bottom=min(269,int(np.ceil(p[:,1].max())))
            if left>right or top>bottom:continue
            xx,yy=np.meshgrid(np.arange(left,right+1)+.5,np.arange(top,bottom+1)+.5)
            a,b,c=p;den=(b[1]-c[1])*(a[0]-c[0])+(c[0]-b[0])*(a[1]-c[1])
            if abs(den)<1e-8:continue
            w0=((b[1]-c[1])*(xx-c[0])+(c[0]-b[0])*(yy-c[1]))/den
            w1=((c[1]-a[1])*(xx-c[0])+(a[0]-c[0])*(yy-c[1]))/den
            weights=np.stack([w0,w1,1-w0-w1],axis=-1);tc=weights@uv[tri]
            tx=np.clip((tc[:,:,0]*color.shape[1]).astype(int),0,color.shape[1]-1)
            ty=np.clip((tc[:,:,1]*color.shape[0]).astype(int),0,color.shape[0]-1)
            dd=weights@depth[tri];target=zb[top:bottom+1,left:right+1]
            mask=(weights.min(-1)>=-.0001)&(dd>target)
            canvas[top:bottom+1,left:right+1][mask]=color[ty,tx,:3][mask];target[mask]=dd[mask]
        im=Image.fromarray(canvas);draw=ImageDraw.Draw(im)
        draw.text((8,275),n,fill="black");draw.text((8,291),mesh[:57],fill="black")
        im.save(out/(n+".png"));sheet.paste(im,((slot%3)*400,(slot//3)*320))
        print(n,mesh,tex,"stride",stride,"vertices",nv,"indices",ni)
    sheet_path=out/("treehouse-catalog.png" if args.treehouses else "special-catalog.png" if args.special else "catalog.png")
    sheet.save(sheet_path);print(sheet_path)

if __name__=="__main__": main()
