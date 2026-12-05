"""Independent Python cryptography client for the local Rust server.

Checks registration, encrypted DH exchange, signed device lookup and rejection of
tampered requests. It is a protocol smoke test, not an Android gameplay test.
Requires Python's cryptography package. No reference emulator code is imported.
"""
import base64
import hashlib
import hmac
import json
from pathlib import Path
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from cryptography.hazmat.primitives.asymmetric import dh
from cryptography.hazmat.primitives import serialization, padding
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

ROOT=Path(__file__).resolve().parents[1]
BASE='http://127.0.0.1:8080'


def request(path, data, method='POST', headers=None):
    body=json.dumps(data,separators=(',',':')).encode() if not isinstance(data,bytes) else data
    req=urllib.request.Request(BASE+path,data=body,method=method,headers={'Content-Type':'application/json',**(headers or {})})
    with urllib.request.urlopen(req,timeout=10) as response:
        return json.load(response)


def main():
    prefix='smoke-'+str(uuid.uuid4())
    account_a=request('/rest/register/external/v1/users',{'installationId':prefix+'a'},'PUT')
    account_b=request('/rest/register/external/v1/users',{'installationId':prefix+'b'},'PUT')
    assert account_a['userId']!=account_b['userId']
    constants=json.loads((ROOT/'runtime/client-constants.json').read_text())
    default_key=base64.b64decode(constants['default_key_base64'])[:16]
    parameters=dh.DHParameterNumbers(int(constants['dh_prime_hex'],16),constants['dh_generator']).parameters()
    private=parameters.generate_private_key()
    der=private.public_key().public_bytes(serialization.Encoding.DER,serialization.PublicFormat.SubjectPublicKeyInfo)
    iv=bytes(range(16))
    padder=padding.PKCS7(128).padder()
    padded=padder.update(der)+padder.finalize()
    encryptor=Cipher(algorithms.AES(default_key),modes.CBC(iv)).encryptor()
    blob=iv+encryptor.update(padded)+encryptor.finalize()

    def wrap(data): return base64.urlsafe_b64encode(b'GIF89a'+data).decode().rstrip('=')
    def unwrap(text): return base64.urlsafe_b64decode(text+'='*(-len(text)%4))[6:]

    cut=len(blob)//2
    response=request('/api/v2/game/new',{'data':{'a':wrap(blob[:cut]),'b':wrap(blob[cut:])}})['data']
    encrypted=unwrap(response['a'])+unwrap(response['b'])
    decryptor=Cipher(algorithms.AES(default_key),modes.CBC(encrypted[:16])).decryptor()
    padded=decryptor.update(encrypted[16:])+decryptor.finalize()
    unpadder=padding.PKCS7(128).unpadder()
    server_public=serialization.load_der_public_key(unpadder.update(padded)+unpadder.finalize())
    key=hashlib.sha256(private.exchange(server_public)).digest()
    query=urllib.parse.urlencode({'ver':'1.8.16','gid':response['gI'],'did':prefix})
    timestamp=str(int(time.time()*1000))
    body=b'{}'
    digest=hmac.new(key,(query+timestamp).encode()+body,hashlib.md5).hexdigest().upper()
    headers={'TTFB-Message-Timestamp':timestamp,'TTFB-Message-Digest':digest}
    devices=request('/api/v1/game/devices?'+query,body,headers=headers)
    assert devices['eC']==0 and devices['data']['devices']==[str(response['gI'])]
    try:
        request('/api/v1/game/devices?'+query,b'{"tampered":true}',headers=headers)
    except urllib.error.HTTPError as error:
        assert error.code==401
    else:
        raise AssertionError('modified request was accepted')
    def signed(path, data):
        payload=json.dumps(data,separators=(',',':')).encode()
        stamp=str(int(time.time()*1000))
        signature=hmac.new(key,(query+stamp).encode()+payload,hashlib.md5).hexdigest().upper()
        return request(path+'?'+query,payload,headers={'TTFB-Message-Timestamp':stamp,'TTFB-Message-Digest':signature})

    initial=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert initial['v']==24 and initial['rE']==2500
    assert len(initial['qs']['qs'])==191 and initial['qs']['vQI']==[0,25,13]
    batch={'data':[
        {'cid':3200,'timestamp':int(timestamp),'args':[2000]},
        {'cid':2001,'timestamp':int(timestamp)+1,'args':[0]}
    ]}
    assert signed('/api/v1/game/command',batch)['eC']==0
    assert signed('/api/v1/game/command',batch)['eC']==0
    saved=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert saved['bY']==2000 and saved['tSp']==initial['tSp']+1
    assert saved['rG']==initial['rG']
    try:
        signed('/api/v1/game/command',{'data':[
            {'cid':3200,'timestamp':int(timestamp)+2,'args':[2001]},
            {'cid':9999,'timestamp':int(timestamp)+3,'args':[0]}
        ]})
    except urllib.error.HTTPError as error:
        assert error.code==501
    else:
        raise AssertionError('unknown game command was accepted')
    after=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert {k:v for k,v in after.items() if k!='lUT'}=={k:v for k,v in saved.items() if k!='lUT'}

    def game_command(cid,args):
        return {'data':[{'cid':cid,'timestamp':int(time.time()*1000),'args':args}]}

    purchase=game_command(1000,[3,250,1550])
    assert signed('/api/v1/game/command',purchase)['eC']==0
    assert signed('/api/v1/game/command',purchase)['eC']==0
    building=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert len(building['bls'])==len(saved['bls'])+1
    assert building['rE']==saved['rE']-150
    new=next(b for b in building['bls'] if b['ty']==3)
    assert new['s']==1 and new['tsD']==20
    assert signed('/api/v1/game/command',game_command(1003,[new['id']]))['eC']==0
    confirmed=game_command(1004,[new['id'],0])
    assert signed('/api/v1/game/command',confirmed)['eC']==0
    assert signed('/api/v1/game/command',confirmed)['eC']==0
    assert signed('/api/v1/game/stop',{})['eC']==0
    reloaded=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert next(b for b in reloaded['bls'] if b['id']==new['id'])['s']==0
    assert reloaded['rG']==saved['rG']-1 and reloaded['xB']==saved['xB']+4
    train=game_command(1700,[0])
    assert signed('/api/v1/game/command',train)['eC']==0
    assert signed('/api/v1/game/command',train)['eC']==0
    army=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert army['wD']['uL']==[0] and army['wD']['uLC'][0]==1
    assert army['rE']==reloaded['rE']  # APK fallback troop price is zero.
    snapshot=game_command(1800,[0])
    assert signed('/api/v1/game/command',snapshot)['eC']==0
    assert signed('/api/v1/game/command',snapshot)['eC']==0
    assert signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']['wD']['uILB'][0]==1
    try:
        signed('/api/v1/game/command',{'data':[
            {'cid':1700,'timestamp':int(time.time()*1000),'args':[0]},
            {'cid':1700,'timestamp':int(time.time()*1000),'args':[99]}
        ]})
    except urllib.error.HTTPError as error:
        assert error.code==400
    else:
        raise AssertionError('unknown troop was trained')
    assert signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']['wD']['uLC'][0]==1
    assert signed('/api/v1/game/command',game_command(1000,[6,1650,1550]))['eC']==0
    factory=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    generator=next(b for b in factory['bls'] if b['ty']==6)
    assert signed('/api/v1/game/command',game_command(1003,[generator['id']]))['eC']==0
    assert signed('/api/v1/game/command',game_command(1004,[generator['id'],0]))['eC']==0
    time.sleep(4.2)  # Native rate: 900/hour, plus the resource granted at completion.
    collection=game_command(1300,[generator['id'],1])
    assert signed('/api/v1/game/command',collection)['eC']==0
    collected=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert collected['rF']>=factory['rF']+2
    assert signed('/api/v1/game/command',collection)['eC']==0
    assert signed('/api/v1/game/stop',{})['eC']==0
    persisted=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert persisted['rF']==collected['rF'] and persisted['wD']['uLC'][0]==1
    remove=game_command(1703,[0,0,1])
    assert signed('/api/v1/game/command',remove)['eC']==0
    assert signed('/api/v1/game/command',remove)['eC']==0
    removed=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert removed['wD']['uL']==[] and removed['wD']['uLC'][0]==0
    assert signed('/api/v1/game/command',game_command(2002,[35]))['eC']==0
    scout=signed('/api/v1/singleplayer/battle/scout',{'data':{'singlePlayerBattle':{'episodeId':1,'missionId':1}}})['data']
    assert bytes(b^170 for b in base64.urlsafe_b64decode(scout['gameProfile']['uN']+'='*(-len(scout['gameProfile']['uN'])%4))).decode()=='Tutorial Camp'
    assert [b['ty'] for b in scout['gameProfile']['bls']]==[9,18,0,7]  # Mystery Camp, Treehouse for the tent
    assert signed('/api/v1/battle/start',{'data':{'opponentId':-1}})['eC']==0
    assert signed('/api/v1/game/command',game_command(2050,[1]))['eC']==0
    result={'data':{'opponentId':-1,'won':True,'starsUnlocked':4,'percentageDestroyed':100,'resourcesGathered':60,'energyGathered':0}}
    assert signed('/api/v1/battle/stop',result)['eC']==0
    assert signed('/api/v1/battle/stop',result)['eC']==0
    won=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert won['rF']==removed['rF']+60 and won['sP']['es'][0]['ms'][0]['sA']==3
    stamp=int(time.time()*1000)
    finish={'data':[{'cid':cid,'timestamp':stamp,'args':[value]} for cid,value in [(2004,0),(1400,0),(2300,294932)]]}
    assert signed('/api/v1/game/command',finish)['eC']==0
    assert signed('/api/v1/game/command',finish)['eC']==0
    complete=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert complete['tSt']==1 and complete['rG']==removed['rG']+5
    assert next(q for q in complete['qs']['qs'] if q['i']==0)['s']==3
    # APK's UID lookup placeholder is explicitly unlinked, not authenticated
    # as a Google account. This request appears after a full Android restart.
    player_json=b'{"p":"uid","si":"sig"}'
    player_padder=padding.PKCS7(128).padder()
    player_plain=player_padder.update(player_json)+player_padder.finalize()
    player_iv=bytes(range(16,32))
    player_cipher=Cipher(algorithms.AES(key[:16]),modes.CBC(player_iv)).encryptor()
    player_value=wrap(player_iv+player_cipher.update(player_plain)+player_cipher.finalize())
    lookup=signed('/api/v1/game/player',{'data':{'pD':player_value}})
    assert lookup['eC']==0 and lookup['data']['eC']!=0 and lookup['data']['gI']==0
    assert signed('/api/v1/battle/stop',result)['eC']==0
    assert signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']['rF']==complete['rF']
    # Upgrade after the tutorial so the native type-13 quest event is enabled.
    assert signed('/api/v1/game/command',game_command(1001,[0]))['eC']==0
    assert signed('/api/v1/game/command',game_command(1003,[0]))['eC']==0
    assert signed('/api/v1/game/command',game_command(1004,[0,0]))['eC']==0
    ready=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert next(q for q in ready['qs']['qs'] if q['i']==11)['s']==2
    reward=game_command(1400,[11])
    assert signed('/api/v1/game/command',reward)['eC']==0
    assert signed('/api/v1/game/command',reward)['eC']==0
    rewarded=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert rewarded['rG']==ready['rG']+5
    assert next(q for q in rewarded['qs']['qs'] if q['i']==11)['s']==3
    try:
        signed('/api/v1/game/command',game_command(1400,[11]))
    except urllib.error.HTTPError as error:
        assert error.code==400
    else:
        raise AssertionError('collected quest paid twice')
    assert signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']['rG']==rewarded['rG']
    name=base64.urlsafe_b64encode(bytes(b^170 for b in 'Camp Test'.encode())).decode().rstrip('=')
    rename={'data':{'username':name}}
    assert signed('/api/v1/game/username',rename)['data']['uN']==name
    assert signed('/api/v1/game/username',rename)['data']['uN']==name
    renamed=signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']
    assert renamed['uN']==name and renamed['rG']==rewarded['rG']
    assert next(q for q in renamed['qs']['qs'] if q['i']==43)['s']==2
    assert signed('/api/v1/game/command',game_command(1400,[43]))['eC']==0
    assert signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']['rG']==renamed['rG']+5
    # Ordinary campaign attempts use separate persistent records. Retrying an
    # old result after scouting another mission must not close the new attempt.
    def profile():
        return signed('/api/v1/game/start',{'data':{}})['data']['gameProfile']

    def rejected(path, data, status):
        try:
            signed(path, data)
        except urllib.error.HTTPError as error:
            assert error.code==status, (path,error.code)
        else:
            raise AssertionError('invalid request accepted: '+path)

    last_stamp=0
    def campaign_data(**fields):
        nonlocal last_stamp
        last_stamp=max(int(time.time()*1000),last_stamp+1)
        return {'data':{'timestamp':last_stamp,**fields}}

    def scout_mission(mid):
        data=campaign_data(singlePlayerBattle={'episodeId':1,'missionId':mid})
        first=signed('/api/v1/singleplayer/battle/scout',data)['data']
        retry=signed('/api/v1/singleplayer/battle/scout',data)['data']
        assert first==retry
        assert first['battleMode']==10 and first['battleType']==3
        assert first['originalLayout'] is False
        return first

    def start_battle():
        start=campaign_data(opponentId=-1)
        assert signed('/api/v1/battle/start',start)['eC']==0
        assert signed('/api/v1/battle/start',start)['eC']==0

    def battle_report(coins,energy,stars=3,percent=100):
        return campaign_data(opponentId=-1,won=stars>0,starsUnlocked=stars,
            percentageDestroyed=percent,resourcesGathered=coins,energyGathered=energy)

    rejected('/api/v1/singleplayer/battle/scout',campaign_data(singlePlayerBattle={'episodeId':1,'missionId':3}),409)
    assert signed('/api/v1/game/command',game_command(1700,[0]))['eC']==0
    camp=scout_mission(2)
    assert camp['gameProfile']['rF']==320 and camp['gameProfile']['rE']==320
    assert camp['layoutSource']=='video-reconstruction' and len(camp['gameProfile']['bls'])==6
    assert camp['gameProfile']['wD']['uLC'][0]==1
    rejected('/api/v1/battle/stop',battle_report(320,320),409)
    start_battle()
    before=profile()
    report2=battle_report(320,320)
    replay2=signed('/api/v1/battle/stop',report2)['data']['replayId']
    assert signed('/api/v1/battle/stop',report2)['data']['replayId']==replay2
    after=profile()
    assert after['rF']==before['rF']+320 and after['rE']==before['rE']+320
    assert next(q for q in after['qs']['qs'] if q['i']==145)['s']==2
    assert signed('/api/v1/game/command',game_command(1400,[145]))['eC']==0
    assert profile()['rG']==after['rG']+3
    scout_mission(3)
    assert signed('/api/v1/battle/stop',report2)['data']['replayId']==replay2
    stale=json.loads(json.dumps(report2))
    stale['data']['resourcesGathered']=319
    rejected('/api/v1/battle/stop',stale,409)
    start_battle()
    loss=battle_report(10,0,0,10)
    assert signed('/api/v1/battle/stop',loss)['eC']==0
    lost=profile()
    m3=next(m for m in lost['sP']['es'][0]['ms'] if m['id']==3)
    assert (m3['sA'],m3['cA'],m3['eA'])==(0,330,340)
    rejected('/api/v1/singleplayer/battle/scout',campaign_data(singlePlayerBattle={'episodeId':1,'missionId':4}),409)
    for mid in [3,4,5,6,7,1]:
        camp=scout_mission(mid)
        start_battle()
        result=battle_report(camp['gameProfile']['rF'],camp['gameProfile']['rE'])
        response=signed('/api/v1/battle/stop',result)
        assert signed('/api/v1/battle/stop',result)['data']==response['data']
    done=profile()
    assert len(done['sP']['es'][0]['ms'])==7
    assert all(m['sA']==3 and m['cA']==0 and m['eA']==0 for m in done['sP']['es'][0]['ms'])
    assert done['sP']['es'][0]['rC'] is False
    reward=game_command(2101,[1])
    assert signed('/api/v1/game/command',reward)['eC']==0
    assert signed('/api/v1/game/command',reward)['eC']==0
    paid=profile()
    assert paid['rG']==done['rG']+25 and paid['sP']['es'][0]['rC'] is True
    time.sleep(.005)  # A distinct command batch, not the same transport retry.
    rejected('/api/v1/game/command',game_command(2101,[1]),400)
    assert profile()['rG']==paid['rG']
    rejected('/api/v1/singleplayer/battle/scout',campaign_data(singlePlayerBattle={'episodeId':2,'missionId':1}),409)
    # Challenge: reconstructed opponents, Next Camp moves on, medals and loot.
    challenge=campaign_data()
    first=signed('/api/v1/battle/scout',challenge)['data']
    assert signed('/api/v1/battle/scout',challenge)['data']==first
    assert first['battleType']==4 and first['opponentId']>=900000 and first['originalLayout'] is False
    second=signed('/api/v1/battle/scout',campaign_data())['data']
    assert second['opponentId']!=first['opponentId']
    rejected('/api/v1/battle/start',campaign_data(opponentId=first['opponentId']),400)
    pvp_start=campaign_data(opponentId=second['opponentId'])
    assert signed('/api/v1/battle/start',pvp_start)['eC']==0
    before_pvp=profile()
    win=campaign_data(opponentId=second['opponentId'],won=True,starsUnlocked=3,percentageDestroyed=100,
        resourcesGathered=5,energyGathered=0)
    assert signed('/api/v1/battle/stop',win)['eC']==0
    assert signed('/api/v1/battle/stop',win)['eC']==0
    after_pvp=profile()
    assert after_pvp['ra']>before_pvp['ra'] and after_pvp['rF']<=before_pvp['rF']+5
    before_boxes=profile()
    stamp=int(time.time()*1000)
    spawn={'data':[{'cid':2500,'timestamp':stamp,'args':[salt]} for salt in [0,1]]}
    assert signed('/api/v1/game/command',spawn)['eC']==0
    assert signed('/api/v1/game/command',spawn)['eC']==0
    boxes=profile()
    assert len(boxes['rB'])==2 and boxes['rB'][0]['id']!=boxes['rB'][1]['id']
    assert [boxes[k] for k in ['rG','rF','rE']]==[before_boxes[k] for k in ['rG','rF','rE']]
    rejected('/api/v1/game/command',game_command(2500,[2]),400)
    # Reconstructed obstacle data is persistent, blocks placement, and uses
    # native TH/builder gates and the recovered once-only gem sequence.
    forest=profile()
    layout=json.loads((ROOT/'server/data/reconstructed-map.json').read_text(encoding='utf-8'))['version']
    assert forest['revMapVersion']==layout and forest['revBoundsVersion']==1 and len(forest['ps'])>40
    tree=next(p for p in forest['ps'] if (p['x'],p['y'])==(50,750))  # Video tree, tL 0.
    house_level=next(b['l'] for b in forest['bls'] if b['ty']==0)
    locked=next(p for p in forest['ps'] if p['tL']>house_level)
    rejected('/api/v1/game/command',game_command(1100,[3,150,750,0,0]),400)
    rejected('/api/v1/game/command',game_command(1100,[3,-350,1550,0,0]),400)
    rejected('/api/v1/game/command',game_command(1200,[locked['id']]),400)
    unchanged=profile()
    assert unchanged['bls']==forest['bls'] and unchanged['rG']==forest['rG']
    # Removal has the video-reconstructed price and timer (apk-prop-rules.json):
    # start, then finish early for gems: like UpdateGameProfile, the server
    # removes the finished prop at once; a late 1203 changes nothing.
    removal=game_command(1200,[tree['id']])
    assert signed('/api/v1/game/command',removal)['eC']==0
    assert signed('/api/v1/game/command',removal)['eC']==0
    started=profile()
    removing=next(p for p in started['ps'] if p['id']==tree['id'])
    assert removing['s']==1 and removing['tsD']>0
    assert started['rF']<forest['rF'] or started['rG']<forest['rG']
    assert any(b['rPI']==tree['id'] for b in started['bus'])
    assert signed('/api/v1/game/command',game_command(1202,[tree['id']]))['eC']==0
    cleared=profile()
    assert not any(b['rPI']==tree['id'] for b in cleared['bus'])
    assert len(cleared['ps'])==len(forest['ps'])-1 and cleared['pSN']==forest['pSN']+1
    assert not any(p['id']==tree['id'] for p in cleared['ps'])
    assert signed('/api/v1/game/command',game_command(1203,[tree['id']]))['eC']==0
    assert profile()['ps']==cleared['ps'] and profile()['rG']==cleared['rG']
    time.sleep(.005)
    rejected('/api/v1/game/command',game_command(1200,[tree['id']]),400)
    assert signed('/api/v1/game/command',game_command(1100,[3,150,750,0,0]))['eC']==0
    moved=next(b for b in profile()['bls'] if b['id']==3)
    assert (moved['x'],moved['y'])==(150,750)
    assert signed('/api/v1/game/command',game_command(2300,[524288]))['eC']==0
    assert profile()['gEF']==524292  # Completed tutorial keeps its HUD.
    print('PASS: crypto/authentication, persistence, atomic commands, APK buildings/training/resources, tutorial, quests, campaign army/unlocks/loss/retry/depleted loot, stale results, episode reward, gift spawning, persistent props/placement/timed removal and completed-tutorial HUD.')


if __name__=='__main__':
    main()
